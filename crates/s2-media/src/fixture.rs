//! Deterministic signals shared by the engine fixture and media tests.
use crate::{AudioCaptureInfo, RawAudioChunk, RawDisplayImage, S2Error};
use s2_spec::DisplayCaptureOptions;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};
use tokio::sync::broadcast;

static FIXTURE_DISPLAY_FRAME: AtomicU64 = AtomicU64::new(0);
pub fn image(
    id: String,
    width: u32,
    height: u32,
    opts: DisplayCaptureOptions,
) -> Result<RawDisplayImage, S2Error> {
    let (w, h) = if let Some(target_w) = opts.width {
        let valid_w =
            DisplayCaptureOptions::validate_width(target_w).map_err(|message| S2Error::Parse {
                message,
                hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
            })?;
        let dst_h = ((u64::from(valid_w) * u64::from(height) + u64::from(width) / 2)
            / u64::from(width))
        .max(1) as u32;
        (valid_w, dst_h)
    } else {
        (640, 360)
    };

    let frame_idx = FIXTURE_DISPLAY_FRAME.fetch_add(1, Ordering::Relaxed);
    let shift = ((frame_idx.wrapping_mul(29)) % 256) as u32;
    let mon_seed: u32 = if id == "mon-2" { 96 } else { 24 };

    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    let w_denom = w.max(1);
    let h_denom = h.max(1);
    for y in 0..h {
        for x in 0..w {
            let checker = (((x + shift) / 16) + ((y + shift / 2) / 16)).is_multiple_of(2);
            let r = (((x * 255) / w_denom + shift) % 256) as u8;
            let g = (((y * 255) / h_denom + if checker { 64 } else { 0 }) % 256) as u8;
            let b = ((mon_seed + shift * 2 + if checker { 32 } else { 0 }) % 256) as u8;
            rgb.push(r);
            rgb.push(g);
            rgb.push(b);
        }
    }

    Ok(RawDisplayImage {
        monitor_id: id,
        width: w,
        height: h,
        native_width: width,
        native_height: height,
        rgb,
    })
}
pub fn audio(
    device_id: String,
    tx: broadcast::Sender<Arc<RawAudioChunk>>,
    stop: Arc<AtomicBool>,
) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
    let sample_rate_hz = 48_000_u32;
    let native_channels = 2_u8;
    let info = AudioCaptureInfo {
        device_id: device_id.clone(),
        sample_rate_hz,
        native_channels,
    };

    let handle = std::thread::Builder::new()
        .name(format!("s2-fixture-audio-{device_id}"))
        .spawn(move || {
            let frames_per_chunk = 512usize;
            let sr = f64::from(sample_rate_hz);
            let mut sample_index: u64 = 0;

            while !stop.load(Ordering::Relaxed) {
                let mut samples =
                    Vec::with_capacity(frames_per_chunk * usize::from(native_channels));
                for _ in 0..frames_per_chunk {
                    let t = (sample_index as f64) / sr;
                    // Periodic bass kick pulse every 0.40s (150 BPM) with sharp exponential decay
                    let beat_phase = t % 0.40;
                    let kick_env = if beat_phase < 0.08 {
                        (-beat_phase * 28.0).exp()
                    } else {
                        0.0
                    };
                    let bass = (0.55 * kick_env)
                        * ((2.0 * std::f64::consts::PI * 95.0 * t).sin()
                            + 0.4 * (2.0 * std::f64::consts::PI * 140.0 * t).sin());
                    let mid_l = 0.22 * (2.0 * std::f64::consts::PI * 660.0 * t).sin();
                    let mid_r = 0.16 * (2.0 * std::f64::consts::PI * 990.0 * t).sin();
                    let treble_l = 0.10 * (2.0 * std::f64::consts::PI * 4_500.0 * t).sin();
                    let treble_r = 0.18 * (2.0 * std::f64::consts::PI * 7_600.0 * t).sin();

                    let l = (bass + mid_l + treble_l).clamp(-1.0, 1.0) as f32;
                    let r = (bass + mid_r + treble_r).clamp(-1.0, 1.0) as f32;
                    samples.push(l);
                    samples.push(r);
                    sample_index = sample_index.wrapping_add(1);
                }

                let chunk = Arc::new(RawAudioChunk {
                    device_id: device_id.clone(),
                    sample_rate_hz,
                    native_channels,
                    samples,
                });
                if tx.send(chunk).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn fixture audio thread: {e}")))?;

    Ok((info, handle))
}

#[cfg(test)]
pub(crate) struct FixtureAdapter;
#[cfg(test)]
impl crate::MediaAdapter for FixtureAdapter {
    fn media_host(&self) -> String {
        "fixture".into()
    }
    fn capture_display_screenshot(
        &self,
        _: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        image("mon-1".into(), 1920, 1080, opts)
    }
    fn start_audio_capture(
        &self,
        _: Option<&str>,
        _: s2_spec::AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        audio("test-audio".into(), tx, stop)
    }
}
