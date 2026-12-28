use crate::FreeBsdAdapter;
use s2_engine::HostAdapter;
use s2_media::{ffmpeg as media, ffmpeg::process::executable, *};
use s2_spec::{AudioDirection, DisplayCaptureOptions};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::sync::broadcast;
fn gap(ns: &str, reason: &str) -> S2Error {
    S2Error::CapabilityUnavailable {
        namespace: ns.into(),
        host: "freebsd".into(),
        reason: reason.into(),
        siblings: vec![],
    }
}
impl FreeBsdAdapter {
    fn media_cache(&self) -> Arc<std::sync::OnceLock<media::MediaProbe>> {
        let mut cache = self
            .media
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache
            .get()
            .is_some_and(|probe| probe.has_ffmpeg != executable("ffmpeg").is_some())
        {
            *cache = Arc::default();
        }
        Arc::clone(&cache)
    }
}

impl s2_engine::MediaAdapter for FreeBsdAdapter {
    fn media_host(&self) -> String {
        self.info().adapter_id
    }
    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        if direction != AudioDirection::Recording {
            return Err(gap(
                "system.audio.playback.spectrum",
                "OSS playback devices do not expose a monitor source. Select a recording device.",
            ));
        }
        let devices = crate::audio::namespace_audio_devices(&self.ns_cache, "freebsd")?;
        let mut inputs = devices
            .iter()
            .filter(|d| d.direction == direction && d.connected);
        let dev = match device_key {
            Some(id) => inputs.find(|d| d.id == id),
            None => inputs
                .clone()
                .find(|d| d.is_default)
                .or_else(|| inputs.next()),
        }
        .ok_or_else(|| {
            gap(
                "system.audio.recording",
                "Select an available OSS input from /dev/sndstat.",
            )
        })?;
        let unit = dev
            .native_id
            .parse::<u32>()
            .map_err(|_| gap("system.audio.recording", "Missing OSS device index"))?;
        let path = format!("/dev/dsp{unit}");
        let unavailable = || {
            gap(
                "system.audio.recording",
                "Check permissions on the selected OSS input and install ffmpeg with OSS input support.",
            )
        };
        let mut child = Command::new(executable("ffmpeg").ok_or_else(unavailable)?)
            .args([
                "-nostdin", "-v", "error", "-f", "oss", "-i", &path, "-ar", "48000", "-ac", "2",
                "-f", "f32le", "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;
        let mut stream = child.stdout.take().expect("piped stdout");
        let (send, recv) = mpsc::sync_channel(2);
        let reader = thread::spawn(move || {
            loop {
                let mut frame = [0u8; 7680];
                if stream.read_exact(&mut frame).is_err() || send.send(frame).is_err() {
                    break;
                }
            }
        });
        let id = dev.id.clone();
        let info = AudioCaptureInfo {
            device_id: id.clone(),
            sample_rate_hz: 48000,
            native_channels: 2,
        };
        let (ready, start) = mpsc::sync_channel(1);
        let cancel = stop.clone();
        let worker = thread::spawn(move || {
            let mut pending = Some(ready);
            while !stop.load(Ordering::Acquire) {
                match recv.recv_timeout(Duration::from_millis(50)) {
                    Ok(buf) => {
                        if pending.take().is_some_and(|r| r.send(()).is_err()) {
                            break;
                        }
                        let samples = buf
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .copied()
                            .map(f32::from_le_bytes)
                            .collect();
                        let _ = tx.send(Arc::new(RawAudioChunk {
                            device_id: id.clone(),
                            sample_rate_hz: 48000,
                            native_channels: 2,
                            samples,
                        }));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if pending
                            .as_ref()
                            .is_some_and(|_| child.try_wait().ok().flatten().is_some())
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            drop(recv);
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
        });
        if start.recv_timeout(Duration::from_secs(5)).is_err() {
            cancel.store(true, Ordering::Release);
            let _ = worker.join();
            return Err(unavailable());
        }
        Ok((info, worker))
    }

    fn capture_display_screenshot(
        &self,
        monitor: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        crate::display::capture(monitor, opts)
    }

    fn media_codecs(&self) -> Vec<String> {
        media::media_codecs(&self.media_cache())
    }

    fn decode_image_file(&self, path: &str) -> Result<RawDisplayImage, S2Error> {
        let host = self.host_label();
        media::decode_image_file(&self.media_cache(), &host, path)
    }

    fn open_h264_encoder(
        &self,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_h264_encoder(&self.media_cache(), &host, width, height, fps)
    }

    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_h264_encoder_with_options(&self.media_cache(), &host, opts)
    }

    fn probe_media_file(&self, path: &str) -> Result<MediaFileProbe, S2Error> {
        let host = self.host_label();
        media::probe_media_file(&self.media_cache(), &host, path)
    }

    fn open_media_file(
        &self,
        opts: MediaFileOpenOptions,
    ) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
        let host = self.host_label();
        media::open_media_file(&self.media_cache(), &host, opts)
    }

    fn open_aac_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_aac_encoder(&self.media_cache(), &host, sample_rate, channels)
    }

    fn open_mp3_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_mp3_encoder(&self.media_cache(), &host, sample_rate, channels)
    }
}
