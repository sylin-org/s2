use crate::audio::devices::{default_device, find_audio_device, read_audio_devices_for_backend};
use crate::capabilities::capability_unavailable;
use crate::command::command_in_path;
use crate::probe::{AudioBackend, CachedProbe, resolve_probe};
use s2_engine::{AudioCaptureInfo, FFT_SIZE, RawAudioChunk, S2Error};
use s2_spec::AudioDirection;
use std::io::Read;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::broadcast;

/// Selected Linux CLI PCM capture tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCaptureTool {
    /// PulseAudio / PipeWire-Pulse `parec` (primary, works on both PulseAudio and PipeWire).
    Parec,
    /// Native PipeWire `pw-record` fallback.
    PwRecord,
}

/// Resolves the PulseAudio / PipeWire capture device name for a target audio endpoint.
///
/// - [`AudioDirection::Playback`]: appends `.monitor` (avoiding duplicate `.monitor.monitor`).
/// - [`AudioDirection::Recording`]: uses the raw `native_id`.
pub fn resolve_capture_target_name(native_id: &str, direction: AudioDirection) -> String {
    let trimmed = native_id.trim();
    match direction {
        AudioDirection::Playback => {
            if trimmed.ends_with(".monitor") {
                trimmed.to_owned()
            } else {
                format!("{trimmed}.monitor")
            }
        }
        AudioDirection::Recording => trimmed.to_owned(),
    }
}

/// Decodes raw little-endian 32-bit float PCM bytes into `f32` samples.
///
/// Trailing incomplete bytes (< 4) are ignored, and non-finite samples (`NaN` / `±inf`) are
/// sanitized to `0.0` so downstream FFT processing stays numerically stable.
pub fn decode_f32le_pcm_bytes(bytes: &[u8]) -> Vec<f32> {
    let (chunks, _) = bytes.as_chunks::<4>();
    let mut out = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let sample = f32::from_le_bytes(*chunk);
        out.push(if sample.is_finite() { sample } else { 0.0 });
    }
    out
}

/// Builds the exact subprocess program and argument vector for streaming raw `float32le` PCM.
pub fn build_capture_command_args(
    tool: AudioCaptureTool,
    native_id: &str,
    direction: AudioDirection,
    sample_rate_hz: u32,
    channels: u8,
) -> (&'static str, Vec<String>) {
    match tool {
        AudioCaptureTool::Parec => {
            let target = resolve_capture_target_name(native_id, direction);
            (
                "parec",
                vec![
                    "--format=float32le".into(),
                    format!("--rate={sample_rate_hz}"),
                    format!("--channels={channels}"),
                    "--latency-msec=20".into(),
                    format!("--device={target}"),
                ],
            )
        }
        AudioCaptureTool::PwRecord => {
            let mut args = vec![
                "--format=f32".into(),
                format!("--rate={sample_rate_hz}"),
                format!("--channels={channels}"),
                "--raw".into(),
            ];
            if direction == AudioDirection::Playback {
                args.push("-P".into());
                args.push("stream.capture.sink=true".into());
            }
            let pw_target = native_id
                .trim()
                .strip_suffix(".monitor")
                .unwrap_or(native_id.trim());
            if !pw_target.is_empty() {
                args.push(format!("--target={pw_target}"));
            }
            args.push("-".into());
            ("pw-record", args)
        }
    }
}

fn audio_capture_namespace(device_key: Option<&str>, direction: AudioDirection) -> String {
    match (device_key, direction) {
        (Some(id), AudioDirection::Playback) => {
            format!("system.audio.playback/{id}.spectrum")
        }
        (Some(id), AudioDirection::Recording) => {
            format!("system.audio.recording/{id}.spectrum")
        }
        (None, AudioDirection::Recording) => "system.audio.recording".into(),
        (None, AudioDirection::Playback) => "system.audio.playback.spectrum".into(),
    }
}

fn detect_audio_capture_tool(backend: AudioBackend) -> Option<AudioCaptureTool> {
    match backend {
        AudioBackend::WirePlumber => {
            if command_in_path("pw-record") {
                Some(AudioCaptureTool::PwRecord)
            } else if command_in_path("parec") {
                Some(AudioCaptureTool::Parec)
            } else {
                None
            }
        }
        AudioBackend::PulsePactl => {
            if command_in_path("parec") {
                Some(AudioCaptureTool::Parec)
            } else if command_in_path("pw-record") {
                Some(AudioCaptureTool::PwRecord)
            } else {
                None
            }
        }
        AudioBackend::None => None,
    }
}

fn terminate_and_reap_child(shared_child: &Mutex<Option<Child>>) {
    let child_opt = shared_child.lock().ok().and_then(|mut guard| guard.take());
    if let Some(mut child) = child_opt {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Starts a demand-activated PipeWire / PulseAudio PCM capture tap streaming `float32le` chunks
/// into `tx` until `stop` becomes `true` or all broadcast subscribers drop.
pub fn start_audio_capture(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
    device_key: Option<&str>,
    direction: AudioDirection,
    tx: broadcast::Sender<Arc<RawAudioChunk>>,
    stop: Arc<AtomicBool>,
) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
    let ns = audio_capture_namespace(device_key, direction);
    let probe = resolve_probe(cache);
    if probe.audio == AudioBackend::None {
        return Err(capability_unavailable(
            &probe,
            host,
            &ns,
            probe.session.unavailable_reason(),
        ));
    }

    let devices = read_audio_devices_for_backend(&probe, host, &ns)?;
    if devices.is_empty() {
        return Err(capability_unavailable(
            &probe,
            host,
            &ns,
            "no active PipeWire or PulseAudio audio endpoints found on this host",
        ));
    }

    let domain = match direction {
        AudioDirection::Playback => "system.audio.playback",
        AudioDirection::Recording => "system.audio.recording",
    };
    let dev = if let Some(key) = device_key.map(str::trim).filter(|s| !s.is_empty()) {
        find_audio_device(&devices, Some(direction), key).ok_or_else(|| S2Error::NotFound {
            domain: domain.to_owned(),
            id: key.to_owned(),
        })?
    } else {
        default_device(&devices, direction).ok_or_else(|| S2Error::NotFound {
            domain: domain.to_owned(),
            id: direction.as_str().to_owned(),
        })?
    };

    let tool = detect_audio_capture_tool(probe.audio).ok_or_else(|| {
        capability_unavailable(
            &probe,
            host,
            &ns,
            "neither `parec` nor `pw-record` was found on PATH; install `pulseaudio-utils` (or `pipewire-pulse`) or `pipewire-utils` to enable real-time audio spectrum capture",
        )
    })?;

    let native_channels = dev.channels.clamp(1, 32);
    let sample_rate_hz = if dev.sample_rate_hz >= 8_000 {
        dev.sample_rate_hz
    } else {
        48_000
    };
    let device_id = dev.id.clone();

    let (program, args) = build_capture_command_args(
        tool,
        &dev.native_id,
        direction,
        sample_rate_hz,
        native_channels,
    );

    let session = probe.session;
    let mut cmd = session.command(program).map_err(S2Error::Adapter)?;
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| S2Error::Adapter(format!("failed to spawn `{program}`: {e}")))?;

    let mut stdout = match child.stdout.take() {
        Some(pipe) => pipe,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(S2Error::Adapter(format!(
                "`{program}` spawned without a readable stdout pipe"
            )));
        }
    };

    let shared_child = Arc::new(Mutex::new(Some(child)));
    let reader_done = Arc::new(AtomicBool::new(false));

    // Watchdog thread polls `stop` every 25ms and kills the capture child promptly even if
    // `stdout.read()` is blocked during complete audio silence.
    let wd_stop = Arc::clone(&stop);
    let wd_done = Arc::clone(&reader_done);
    let wd_child = Arc::clone(&shared_child);
    let watchdog = thread::Builder::new()
        .name("s2-linux-audio-wd".into())
        .spawn(move || {
            let mut checked = std::time::Instant::now();
            while !wd_done.load(Ordering::Acquire) {
                let expired = checked.elapsed() >= Duration::from_millis(500) && {
                    checked = std::time::Instant::now();
                    !session.valid()
                };
                if expired || wd_stop.load(Ordering::Acquire) {
                    if let Ok(mut guard) = wd_child.lock()
                        && let Some(ref mut proc_child) = *guard
                    {
                        let _ = proc_child.kill();
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        })
        .ok();

    let info = AudioCaptureInfo {
        device_id: device_id.clone(),
        sample_rate_hz,
        native_channels,
    };

    let chunk_bytes = FFT_SIZE * usize::from(native_channels) * 4;
    let tap_stop = Arc::clone(&stop);
    let tap_done = Arc::clone(&reader_done);
    let tap_child = Arc::clone(&shared_child);
    let tap_device_id = device_id;

    let spawn_res = thread::Builder::new()
        .name("s2-linux-audio-tap".into())
        .spawn(move || {
            let mut buf = vec![0_u8; chunk_bytes];
            let mut filled = 0_usize;

            while !tap_stop.load(Ordering::Acquire) {
                match stdout.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        filled += n;
                        if tap_stop.load(Ordering::Acquire) {
                            break;
                        }
                        if filled == chunk_bytes {
                            let samples = decode_f32le_pcm_bytes(&buf);
                            filled = 0;
                            let chunk = Arc::new(RawAudioChunk {
                                device_id: tap_device_id.clone(),
                                sample_rate_hz,
                                native_channels,
                                samples,
                            });
                            if tx.send(chunk).is_err() {
                                tap_stop.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }

            // Close pipe read end first, stop watchdog, and guarantee child is killed + reaped.
            drop(stdout);
            tap_stop.store(true, Ordering::Release);
            tap_done.store(true, Ordering::Release);
            terminate_and_reap_child(&tap_child);
            if let Some(wd) = watchdog {
                let _ = wd.join();
            }
        });

    match spawn_res {
        Ok(handle) => Ok((info, handle)),
        Err(e) => {
            stop.store(true, Ordering::Release);
            reader_done.store(true, Ordering::Release);
            terminate_and_reap_child(&shared_child);
            Err(S2Error::Adapter(format!(
                "failed to spawn Linux audio tap reader thread: {e}"
            )))
        }
    }
}
