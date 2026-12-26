//! Typed Reactive Media Pipeline Spine (`SignalKind`, `PipelineSpec`, slot compatibility
//! checker, encoder session traits, reactive `file://` image watcher, and demand-activated
//! shared [`MediaPipelineHub`] fan-out).

use crate::adapter::{
    HardwareAccel, MediaFileOpenOptions, MediaFilePacket, MediaFileProbe, MediaFileReaderSession,
    PlatformAdapter, S2Error, VideoEncodeOptions,
};
use crate::codec::{S2OutputFormat, WireFormat};
use crate::display::{
    DisplayCaptureSession, DisplayStreamPacket, RawDisplayImage, ScreenPhysicsTracker,
    encode_display_with_ladder, resize_rgb_aspect, rgb_to_gray,
};
use crate::dsp::{AudioTapHub, AudioTapSubscription, RawAudioChunk};
use crate::fmp4::{
    AacTrackConfig, Fmp4Muxer, Fmp4Sample, H264TrackConfig, f32_pcm_to_i16le_bytes,
    wav_streaming_header,
};
use futures_core::Stream;
use futures_util::stream;
use linqr_wire::AuthorizedRule;
use s2_spec::{
    AudioChannelLayout, AudioDirection, DisplayCaptureOptions, DisplayColorMode,
    DisplayCompression,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

pub use crate::pipeline_model::*;
mod encoders;
pub use encoders::*;
mod images;
pub use images::*;
mod wav;
pub use wav::*;
mod streams;
pub use streams::*;
mod audio;
use audio::*;
mod image_worker;
use image_worker::*;
mod file_mp4;
use file_mp4::*;
mod video_mp4;
use video_mp4::*;

/// Polling interval used to detect on-disk modifications for reactive `FileImage` sources.
pub const FILE_IMAGE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Heartbeat interval emitting a lightweight VFR IDR frame for static/reactive `FileImage + Audio` MP4 streams.
const STATIC_IMAGE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);

// ============================================================================
// Image & PCM Preparation Helpers
// ============================================================================

fn ensure_even_rgb(img: RawDisplayImage) -> RawDisplayImage {
    let w = img.width;
    let h = img.height;
    if w >= 2 && h >= 2 && w.is_multiple_of(2) && h.is_multiple_of(2) {
        return img;
    }
    let ew = if w < 2 { 2 } else { w & !1 };
    let eh = if h < 2 { 2 } else { h & !1 };
    let mut rgb = vec![0u8; (ew as usize) * (eh as usize) * 3];
    for y in 0..eh as usize {
        let sy = y.min((h.saturating_sub(1)) as usize);
        for x in 0..ew as usize {
            let sx = x.min((w.saturating_sub(1)) as usize);
            let src_idx = (sy * (w as usize) + sx) * 3;
            let dst_idx = (y * (ew as usize) + x) * 3;
            if src_idx + 2 < img.rgb.len() {
                rgb[dst_idx] = img.rgb[src_idx];
                rgb[dst_idx + 1] = img.rgb[src_idx + 1];
                rgb[dst_idx + 2] = img.rgb[src_idx + 2];
            }
        }
    }
    RawDisplayImage {
        monitor_id: img.monitor_id,
        width: ew,
        height: eh,
        native_width: img.native_width,
        native_height: img.native_height,
        rgb,
    }
}

fn prepare_image_rgb(
    img: &RawDisplayImage,
    width: Option<u32>,
    mode: DisplayColorMode,
    require_even: bool,
) -> RawDisplayImage {
    let mut prepared = if let Some(target_w) = width
        && img.width > target_w
    {
        let (rw, rh, buf) = resize_rgb_aspect(&img.rgb, img.width, img.height, target_w);
        RawDisplayImage {
            monitor_id: img.monitor_id.clone(),
            width: rw,
            height: rh,
            native_width: img.native_width,
            native_height: img.native_height,
            rgb: buf,
        }
    } else {
        img.clone()
    };

    if require_even {
        prepared = ensure_even_rgb(prepared);
    }

    if mode == DisplayColorMode::Gray {
        let gray = rgb_to_gray(&prepared.rgb);
        let mut rgb_gray = Vec::with_capacity(gray.len() * 3);
        for g in gray {
            rgb_gray.push(g);
            rgb_gray.push(g);
            rgb_gray.push(g);
        }
        prepared.rgb = rgb_gray;
    }

    prepared
}

fn convert_interleaved_channels(samples: &[f32], src_ch: usize, dst_ch: usize) -> Vec<f32> {
    let src_ch = src_ch.max(1);
    let dst_ch = dst_ch.max(1);
    if src_ch == dst_ch {
        return samples.to_vec();
    }
    let frames = samples.len() / src_ch;
    let mut out = Vec::with_capacity(frames * dst_ch);
    for frame in samples.chunks_exact(src_ch) {
        if dst_ch == 1 {
            let sum: f32 = frame.iter().copied().sum();
            out.push(sum / (src_ch as f32));
        } else if dst_ch == 2 {
            match src_ch {
                1 => {
                    out.push(frame[0]);
                    out.push(frame[0]);
                }
                4 => {
                    let l = (frame[0] + 0.707 * frame[2]) / 1.707;
                    let r = (frame[1] + 0.707 * frame[3]) / 1.707;
                    out.push(l);
                    out.push(r);
                }
                6 => {
                    let l = (frame[0] + 0.707 * frame[2] + 0.707 * frame[4]) / 2.414;
                    let r = (frame[1] + 0.707 * frame[2] + 0.707 * frame[5]) / 2.414;
                    out.push(l);
                    out.push(r);
                }
                8 => {
                    let l =
                        (frame[0] + 0.707 * frame[2] + 0.5 * frame[4] + 0.5 * frame[6]) / 2.707;
                    let r =
                        (frame[1] + 0.707 * frame[2] + 0.5 * frame[5] + 0.5 * frame[7]) / 2.707;
                    out.push(l);
                    out.push(r);
                }
                _ => {
                    out.push(frame[0]);
                    out.push(frame[1]);
                }
            }
        } else {
            for ch in 0..dst_ch {
                let s = if ch < src_ch {
                    frame[ch]
                } else if src_ch == 1 {
                    frame[0]
                } else {
                    0.0
                };
                out.push(s);
            }
        }
    }
    out
}

fn resample_interleaved_linear(
    samples: &[f32],
    channels: usize,
    src_rate: u32,
    dst_rate: u32,
) -> Vec<f32> {
    let ch = channels.max(1);
    if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 || samples.len() < ch {
        return samples.to_vec();
    }
    let src_frames = samples.len() / ch;
    let dst_frames = ((src_frames as u64) * u64::from(dst_rate))
        .div_ceil(u64::from(src_rate))
        .max(1) as usize;
    let ratio = (src_rate as f64) / (dst_rate as f64);
    let mut out = Vec::with_capacity(dst_frames * ch);
    for df in 0..dst_frames {
        let src_pos = (df as f64) * ratio;
        let i0 = (src_pos.floor() as usize).min(src_frames - 1);
        let i1 = (i0 + 1).min(src_frames - 1);
        let frac = (src_pos - (i0 as f64)) as f32;
        for c in 0..ch {
            let a = samples[i0 * ch + c];
            let b = samples[i1 * ch + c];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

fn ensure_adts_frame(raw_aac: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    // Already framed with ADTS syncword (0xFFF)
    if raw_aac.len() >= 7 && raw_aac[0] == 0xFF && (raw_aac[1] & 0xF0) == 0xF0 {
        return raw_aac.to_vec();
    }
    let sr_idx: u8 = match sample_rate {
        96_000 => 0,
        88_200 => 1,
        64_000 => 2,
        48_000 => 3,
        44_100 => 4,
        32_000 => 5,
        24_000 => 6,
        22_050 => 7,
        16_000 => 8,
        12_000 => 9,
        11_025 => 10,
        8_000 => 11,
        7_350 => 12,
        _ => 3,
    };
    let ch_cfg: u8 = (channels.min(7) as u8).max(1);
    let profile: u8 = 1; // AAC-LC (object type 2 - 1)
    let frame_len = (7 + raw_aac.len()).min(0x1FFF);

    let mut out = Vec::with_capacity(7 + raw_aac.len());
    out.push(0xFF);
    out.push(0xF1); // MPEG-4, layer 0, no CRC
    out.push(((profile & 0x03) << 6) | ((sr_idx & 0x0F) << 2) | ((ch_cfg >> 2) & 0x01));
    out.push(((ch_cfg & 0x03) << 6) | (((frame_len >> 11) & 0x03) as u8));
    out.push(((frame_len >> 3) & 0xFF) as u8);
    out.push((((frame_len & 0x07) as u8) << 5) | 0x1F);
    out.push(0xFC);
    out.extend_from_slice(raw_aac);
    out
}

fn file_signature(path: &str) -> Option<(Option<SystemTime>, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

fn matches_motion_filter(
    packet: &DisplayStreamPacket,
    filter: Option<&AuthorizedRule<s2_spec::DisplayPreviewScalar>>,
) -> Result<bool,S2Error> {
    crate::watch::matches_frame(filter, ||packet.frame.to_scalar())
}

// ============================================================================
// Multi-Track Audio PCM Mixer
// ============================================================================

struct AudioTrackInput {
    sub: AudioTapSubscription,
    gain: f32,
    fifo: VecDeque<f32>,
}

struct MultiTrackAudioMixer {
    primary: AudioTrackInput,
    secondaries: Vec<AudioTrackInput>,
    sample_rate_hz: u32,
    target_channels: u16,
}

impl MultiTrackAudioMixer {
    fn open(
        audio_hub: &AudioTapHub,
        adapter: &Arc<dyn PlatformAdapter>,
        sources: &[(Option<String>, AudioDirection, f32, Option<AudioChannelLayout>)],
    ) -> Result<Self, S2Error> {
        if sources.is_empty() {
            return Err(S2Error::Parse {
                message: "audio mixer requires at least one audio source".into(),
                hint: "Provide `audio`, `audio/playback`, or `audio/mic`.".into(),
            });
        }

        let mut inputs = Vec::with_capacity(sources.len());
        let mut explicit_channels: Option<usize> = None;

        for (device_key, direction, gain, ch_layout) in sources {
            let sub = audio_hub.subscribe(adapter, device_key.as_deref(), *direction)?;
            if explicit_channels.is_none() {
                explicit_channels = ch_layout.and_then(AudioChannelLayout::channel_count);
            }
            inputs.push(AudioTrackInput {
                sub,
                gain: *gain,
                fifo: VecDeque::new(),
            });
        }

        let sample_rate_hz = inputs[0].sub.info.sample_rate_hz.max(8_000);
        let native_ch = usize::from(inputs[0].sub.info.native_channels.max(1));
        let target_channels = explicit_channels.unwrap_or(native_ch).clamp(1, 8) as u16;

        let mut iter = inputs.into_iter();
        let primary = iter.next().expect("checked non-empty");
        let secondaries = iter.collect();

        Ok(Self {
            primary,
            secondaries,
            sample_rate_hz,
            target_channels,
        })
    }

    fn mix_primary_chunk(&mut self, chunk: &RawAudioChunk) -> (Vec<f32>, f32) {
        let dst_ch = usize::from(self.target_channels);
        let mut primary_pcm = convert_interleaved_channels(
            &chunk.samples,
            usize::from(chunk.native_channels.max(1)),
            dst_ch,
        );
        if chunk.sample_rate_hz != self.sample_rate_hz {
            primary_pcm = resample_interleaved_linear(
                &primary_pcm,
                dst_ch,
                chunk.sample_rate_hz,
                self.sample_rate_hz,
            );
        }

        if self.secondaries.is_empty() {
            return (primary_pcm, self.primary.gain);
        }

        let max_fifo = (self.sample_rate_hz as usize) * dst_ch / 2;
        for sample in &mut primary_pcm {
            *sample *= self.primary.gain;
        }

        for sec in &mut self.secondaries {
            loop {
                match sec.sub.rx.try_recv() {
                    Ok(sec_chunk) => {
                        let mut converted = convert_interleaved_channels(
                            &sec_chunk.samples,
                            usize::from(sec_chunk.native_channels.max(1)),
                            dst_ch,
                        );
                        if sec_chunk.sample_rate_hz != self.sample_rate_hz {
                            converted = resample_interleaved_linear(
                                &converted,
                                dst_ch,
                                sec_chunk.sample_rate_hz,
                                self.sample_rate_hz,
                            );
                        }
                        sec.fifo.extend(converted);
                        if sec.fifo.len() > max_fifo {
                            let excess = sec.fifo.len() - max_fifo;
                            sec.fifo.drain(..excess);
                        }
                    }
                    Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }

            for out_s in &mut primary_pcm {
                if let Some(sec_s) = sec.fifo.pop_front() {
                    *out_s += sec_s * sec.gain;
                } else {
                    break;
                }
            }
        }

        for sample in &mut primary_pcm {
            *sample = sample.clamp(-1.0, 1.0);
        }

        (primary_pcm, 1.0)
    }
}

// ============================================================================
// Demand-Activated Shared Media Pipeline Hub (`MediaPipelineHub`)
// ============================================================================

/// Canonical deduplication key for a shared media pipeline worker in [`MediaPipelineHub`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PipelineKey {
    pub sources: Vec<CanonicalPipelineSource>,
    pub output: S2OutputFormat,
    pub hw: HardwareAccel,
    pub bitrate_kbps: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CanonicalPipelineSource {
    ScreenCapture {
        monitor_key: Option<String>,
        width: Option<u32>,
        mode: DisplayColorMode,
        interval_us: u64,
        filter_json: Option<String>,
    },
    FileImage {
        path: String,
        width: Option<u32>,
        mode: DisplayColorMode,
    },
    FileMedia {
        path: String,
        width: Option<u32>,
        mode: DisplayColorMode,
        video_enabled: bool,
        audio_enabled: bool,
        gain_milli: i32,
        channels: Option<AudioChannelLayout>,
        loop_media: bool,
        signals: SignalSet,
    },
    Audio {
        device_key: Option<String>,
        direction: AudioDirection,
        gain_milli: i32,
        channels: Option<AudioChannelLayout>,
    },
}

impl PipelineKey {
    pub fn from_spec(spec: &PipelineSpec) -> Self {
        let sources = spec
            .sources
            .iter()
            .map(|src| match src {
                PipelineSource::ScreenCapture {
                    monitor_key,
                    width,
                    mode,
                    interval,
                    motion_filter,
                } => CanonicalPipelineSource::ScreenCapture {
                    monitor_key: monitor_key
                        .as_deref()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty()),
                    width: *width,
                    mode: *mode,
                    interval_us: (interval.as_micros().min(u64::MAX as u128) as u64).max(8_000),
                    filter_json: motion_filter
                        .as_ref()
                        .and_then(|q| serde_json::to_string(q).ok()),
                },
                PipelineSource::FileImage { path, width, mode } => {
                    CanonicalPipelineSource::FileImage {
                        path: normalize_file_path(path),
                        width: *width,
                        mode: *mode,
                    }
                }
                PipelineSource::FileMedia {
                    path,
                    width,
                    mode,
                    video_enabled,
                    audio_enabled,
                    gain,
                    channels,
                    loop_media,
                    signals,
                } => CanonicalPipelineSource::FileMedia {
                    path: normalize_file_path(path),
                    width: *width,
                    mode: *mode,
                    video_enabled: *video_enabled,
                    audio_enabled: *audio_enabled,
                    gain_milli: (*gain * 1000.0).round() as i32,
                    channels: *channels,
                    loop_media: *loop_media,
                    signals: *signals,
                },
                PipelineSource::Audio {
                    device_key,
                    direction,
                    gain,
                    channels,
                } => CanonicalPipelineSource::Audio {
                    device_key: device_key
                        .as_deref()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty()),
                    direction: *direction,
                    gain_milli: (*gain * 1000.0).round() as i32,
                    channels: *channels,
                },
            })
            .collect();
        Self {
            sources,
            output: spec.output,
            hw: spec.hw,
            bitrate_kbps: spec.bitrate_kbps,
        }
    }
}

/// Broadcast media chunk emitted by a running [`MediaPipelineHub`] worker.
#[derive(Clone, Debug)]
pub struct MediaPipelineChunk {
    pub bytes: Arc<Vec<u8>>,
    pub is_keyframe: bool,
    pub seq: u64,
    pub mime: &'static str,
    pub encoder: String,
}

type SharedPipelineTx =
    Arc<Mutex<Option<broadcast::Sender<Arc<Result<MediaPipelineChunk, S2Error>>>>>>;

const PIPELINE_CHANNEL_CAPACITY: usize = 128;
const PIPELINE_FINITE_HIGH_WATER: usize = 96;

/// RAII worker-side sender handle that automatically closes the shared broadcast channel
/// when the worker exits (ensuring finite streams terminate cleanly with `RecvError::Closed`).
struct PipelineTx {
    tx: broadcast::Sender<Arc<Result<MediaPipelineChunk, S2Error>>>,
    shared_tx: SharedPipelineTx,
    finite_backpressure: bool,
}

impl PipelineTx {
    fn new(
        tx: broadcast::Sender<Arc<Result<MediaPipelineChunk, S2Error>>>,
        shared_tx: SharedPipelineTx,
        finite_backpressure: bool,
    ) -> Self {
        Self {
            tx,
            shared_tx,
            finite_backpressure,
        }
    }

    fn send_chunk(&self, chunk: MediaPipelineChunk, stop: &AtomicBool) -> bool {
        if self.finite_backpressure {
            while !stop.load(Ordering::Relaxed)
                && self.tx.receiver_count() > 0
                && self.tx.len() >= PIPELINE_FINITE_HIGH_WATER
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            if stop.load(Ordering::Relaxed) || self.tx.receiver_count() == 0 {
                return false;
            }
        }
        let _ = self.tx.send(Arc::new(Ok(chunk)));
        true
    }

    fn send_err(&self, err: S2Error) {
        let _ = self.tx.send(Arc::new(Err(err)));
    }
}

impl Drop for PipelineTx {
    fn drop(&mut self) {
        let mut guard = self
            .shared_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.take();
    }
}

struct ActiveMediaPipeline {
    init_segment: Arc<Vec<u8>>,
    mime: &'static str,
    encoder: String,
    tx: SharedPipelineTx,
    force_keyframe: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    _join: Mutex<Option<JoinHandle<()>>>,
}

impl ActiveMediaPipeline {
    fn subscribe_rx(&self) -> Option<broadcast::Receiver<Arc<Result<MediaPipelineChunk, S2Error>>>> {
        let guard = self
            .tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().map(broadcast::Sender::subscribe)
    }
}

impl Drop for ActiveMediaPipeline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Active subscriber handle to a shared [`MediaPipelineHub`] encoder pipeline.
///
/// - Subscriber #1 spawns ONE encoder worker and caches `init_segment` (`RIFF/WAV` header or `ftyp+moov`).
/// - Subscribers #2..#N immediately receive `init_segment`, trigger `force_keyframe` on the running
///   encoder, and tap straight into the exact same encoder instance.
/// - Dropping the last subscriber stops the worker immediately (0% idle CPU / 0% idle GPU).
pub struct MediaPipelineSubscription {
    _pipeline: Arc<ActiveMediaPipeline>,
    pub init_segment: Arc<Vec<u8>>,
    pub mime: &'static str,
    pub encoder: String,
    pub rx: broadcast::Receiver<Arc<Result<MediaPipelineChunk, S2Error>>>,
}

impl MediaPipelineSubscription {
    /// Returns the number of concurrent subscribers sharing this running encoder pipeline.
    pub fn shared_subscriber_count(&self) -> usize {
        Arc::strong_count(&self._pipeline)
    }

    /// Requests an immediate IDR keyframe from the shared video encoder (no-op for audio-only).
    pub fn request_keyframe(&self) {
        self._pipeline.force_keyframe.store(true, Ordering::Release);
    }
}

/// Live count of active demand-activated media/capture taps across an [`crate::S2Engine`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveTapSummary {
    pub audio_taps: usize,
    pub display_streams: usize,
    pub media_pipelines: usize,
    pub total: usize,
}

/// Demand-activated shared media pipeline hub multiplexing one live encoder/muxer worker per
/// canonical [`PipelineKey`] across all concurrent subscribers.
#[derive(Default)]
pub struct MediaPipelineHub {
    pipelines: Mutex<HashMap<PipelineKey, Weak<ActiveMediaPipeline>>>,
    finite_pipelines: Mutex<Vec<Weak<ActiveMediaPipeline>>>,
}

impl MediaPipelineHub {
    pub fn new() -> Self {
        Self {
            pipelines: Mutex::new(HashMap::new()),
            finite_pipelines: Mutex::new(Vec::new()),
        }
    }

    /// Returns the number of currently active shared or finite media pipeline workers.
    pub fn active_pipeline_count(&self) -> usize {
        let mut guard = self
            .pipelines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, weak| weak.strong_count() > 0);
        let shared = guard.len();
        drop(guard);

        let mut finite = self
            .finite_pipelines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        finite.retain(|weak| weak.strong_count() > 0);
        shared + finite.len()
    }

    /// Subscribes to (or starts on demand) the shared media pipeline matching `spec`.
    pub fn subscribe(
        &self,
        adapter: &Arc<dyn PlatformAdapter>,
        audio_hub: &Arc<AudioTapHub>,
        spec: &PipelineSpec,
    ) -> Result<MediaPipelineSubscription, S2Error> {
        validate_pipeline_slots(spec)?;
        let is_finite = spec.is_finite();
        let key = PipelineKey::from_spec(spec);

        if !is_finite {
            let mut guard = self
                .pipelines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.retain(|_, weak| weak.strong_count() > 0);

            if let Some(existing) = guard.get(&key).and_then(Weak::upgrade)
                && let Some(rx) = existing.subscribe_rx()
            {
                existing.force_keyframe.store(true, Ordering::Release);
                return Ok(MediaPipelineSubscription {
                    init_segment: Arc::clone(&existing.init_segment),
                    mime: existing.mime,
                    encoder: existing.encoder.clone(),
                    _pipeline: existing,
                    rx,
                });
            }
        }

        let (tx, rx) =
            broadcast::channel::<Arc<Result<MediaPipelineChunk, S2Error>>>(PIPELINE_CHANNEL_CAPACITY);
        let shared_tx: SharedPipelineTx = Arc::new(Mutex::new(Some(tx.clone())));
        let worker_tx = PipelineTx::new(tx, Arc::clone(&shared_tx), is_finite);
        let force_keyframe = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let (init_segment, mime, encoder, join_handle) = match spec.output {
            S2OutputFormat::AudioWav => start_audio_wav_worker(
                adapter,
                audio_hub,
                spec,
                worker_tx,
                Arc::clone(&stop),
            )?,
            S2OutputFormat::AudioAac => start_audio_encoded_worker(
                adapter,
                audio_hub,
                spec,
                false,
                worker_tx,
                Arc::clone(&stop),
            )?,
            S2OutputFormat::AudioMp3 => start_audio_encoded_worker(
                adapter,
                audio_hub,
                spec,
                true,
                worker_tx,
                Arc::clone(&stop),
            )?,
            S2OutputFormat::VideoMp4 => start_video_mp4_worker(
                adapter,
                audio_hub,
                spec,
                worker_tx,
                Arc::clone(&force_keyframe),
                Arc::clone(&stop),
            )?,
            S2OutputFormat::ImagePng
            | S2OutputFormat::ImageJpeg
            | S2OutputFormat::Wire(WireFormat::MultipartMixedReplace) => start_image_pipeline_worker(
                adapter,
                spec,
                worker_tx,
                Arc::clone(&stop),
            )?,
            S2OutputFormat::Wire(_) | S2OutputFormat::TextPlain | S2OutputFormat::TextAnsi => {
                return Err(S2Error::Parse {
                    message: format!("unsupported media pipeline output `{}`", spec.output.as_mime()),
                    hint: "Use `as wav`, `as aac`, `as mp3`, `as mp4`, `as mjpeg`, `as png`, or `as jpeg`.".into(),
                });
            }
        };

        let init_arc = Arc::new(init_segment);
        let pipeline = Arc::new(ActiveMediaPipeline {
            init_segment: Arc::clone(&init_arc),
            mime,
            encoder: encoder.clone(),
            tx: shared_tx,
            force_keyframe,
            stop,
            _join: Mutex::new(Some(join_handle)),
        });

        if is_finite {
            let mut finite = self
                .finite_pipelines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            finite.retain(|weak| weak.strong_count() > 0);
            finite.push(Arc::downgrade(&pipeline));
        } else {
            let mut guard = self
                .pipelines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.retain(|_, weak| weak.strong_count() > 0);
            guard.insert(key, Arc::downgrade(&pipeline));
        }

        Ok(MediaPipelineSubscription {
            _pipeline: pipeline,
            init_segment: init_arc,
            mime,
            encoder,
            rx,
        })
    }
}

// ============================================================================
// Worker Builders Inside `MediaPipelineHub`
// ============================================================================

type WorkerLaunchResult = Result<(Vec<u8>, &'static str, String, JoinHandle<()>), S2Error>;

type LiveAudioSourceSpec = (Option<String>, AudioDirection, f32, Option<AudioChannelLayout>);

struct FileAudioSourceSpec {
    path: String,
    gain: f32,
    channels: Option<AudioChannelLayout>,
    loop_media: bool,
}

fn extract_audio_sources(spec: &PipelineSpec) -> Vec<LiveAudioSourceSpec> {
    spec.sources
        .iter()
        .filter_map(|src| match src {
            PipelineSource::Audio {
                device_key,
                direction,
                gain,
                channels,
            } => Some((device_key.clone(), *direction, *gain, *channels)),
            _ => None,
        })
        .collect()
}

fn extract_file_audio_sources(spec: &PipelineSpec) -> Vec<FileAudioSourceSpec> {
    spec.sources
        .iter()
        .filter_map(|src| match src {
            PipelineSource::FileMedia {
                path,
                audio_enabled,
                gain,
                channels,
                loop_media,
                signals,
                ..
            } if *audio_enabled && signals.has_audio() => Some(FileAudioSourceSpec {
                path: normalize_file_path(path),
                gain: *gain,
                channels: *channels,
                loop_media: *loop_media,
            }),
            _ => None,
        })
        .collect()
}

struct SecondaryFileAudioTrack {
    reader: Box<dyn MediaFileReaderSession>,
    gain: f32,
    fifo: VecDeque<f32>,
    eof: bool,
}

/// Mixes a primary decoded PCM chunk (from a `FileMedia` reader) with any secondary
/// `FileMedia` audio readers and/or live `AudioTapHub` subscriptions.
struct AuxAudioMixer {
    secondary_files: Vec<SecondaryFileAudioTrack>,
    live_taps: Vec<AudioTrackInput>,
    sample_rate_hz: u32,
    target_channels: u16,
}

impl AuxAudioMixer {
    fn open(
        adapter: &Arc<dyn PlatformAdapter>,
        audio_hub: &Arc<AudioTapHub>,
        secondary_file_specs: &[FileAudioSourceSpec],
        live_specs: &[LiveAudioSourceSpec],
        sample_rate_hz: u32,
        target_channels: u16,
    ) -> Result<Self, S2Error> {
        let mut secondary_files = Vec::with_capacity(secondary_file_specs.len());
        for spec in secondary_file_specs {
            let reader = adapter.open_media_file(MediaFileOpenOptions {
                path: spec.path.clone(),
                want_video: false,
                want_audio: true,
                target_width: None,
                color_mode: DisplayColorMode::Rgb,
                loop_media: spec.loop_media,
            })?;
            secondary_files.push(SecondaryFileAudioTrack {
                reader,
                gain: spec.gain,
                fifo: VecDeque::new(),
                eof: false,
            });
        }

        let mut live_taps = Vec::with_capacity(live_specs.len());
        for (device_key, direction, gain, _) in live_specs {
            let sub = audio_hub.subscribe(adapter, device_key.as_deref(), *direction)?;
            live_taps.push(AudioTrackInput {
                sub,
                gain: *gain,
                fifo: VecDeque::new(),
            });
        }

        Ok(Self {
            secondary_files,
            live_taps,
            sample_rate_hz: sample_rate_hz.max(8_000),
            target_channels: target_channels.clamp(1, 8),
        })
    }

    fn has_live_taps(&self) -> bool {
        !self.live_taps.is_empty()
    }

    fn mix_primary(&mut self, chunk: &RawAudioChunk, primary_gain: f32) -> Vec<f32> {
        let dst_ch = usize::from(self.target_channels);
        let mut pcm = convert_interleaved_channels(
            &chunk.samples,
            usize::from(chunk.native_channels.max(1)),
            dst_ch,
        );
        if chunk.sample_rate_hz != self.sample_rate_hz {
            pcm = resample_interleaved_linear(
                &pcm,
                dst_ch,
                chunk.sample_rate_hz,
                self.sample_rate_hz,
            );
        }
        for s in &mut pcm {
            *s *= primary_gain;
        }

        for sec in &mut self.secondary_files {
            while !sec.eof && sec.fifo.len() < pcm.len() {
                match sec.reader.next_packet() {
                    Ok(MediaFilePacket::AudioChunk(c)) => {
                        let mut conv = convert_interleaved_channels(
                            &c.samples,
                            usize::from(c.native_channels.max(1)),
                            dst_ch,
                        );
                        if c.sample_rate_hz != self.sample_rate_hz {
                            conv = resample_interleaved_linear(
                                &conv,
                                dst_ch,
                                c.sample_rate_hz,
                                self.sample_rate_hz,
                            );
                        }
                        sec.fifo.extend(conv);
                    }
                    Ok(MediaFilePacket::VideoFrame { .. }) => {}
                    Ok(MediaFilePacket::EndOfStream) | Err(_) => {
                        sec.eof = true;
                        break;
                    }
                }
            }
            for out_s in &mut pcm {
                if let Some(sec_s) = sec.fifo.pop_front() {
                    *out_s += sec_s * sec.gain;
                } else {
                    break;
                }
            }
        }

        let max_fifo = (self.sample_rate_hz as usize) * dst_ch / 2;
        for live in &mut self.live_taps {
            loop {
                match live.sub.rx.try_recv() {
                    Ok(lc) => {
                        let mut conv = convert_interleaved_channels(
                            &lc.samples,
                            usize::from(lc.native_channels.max(1)),
                            dst_ch,
                        );
                        if lc.sample_rate_hz != self.sample_rate_hz {
                            conv = resample_interleaved_linear(
                                &conv,
                                dst_ch,
                                lc.sample_rate_hz,
                                self.sample_rate_hz,
                            );
                        }
                        live.fifo.extend(conv);
                        if live.fifo.len() > max_fifo {
                            let excess = live.fifo.len() - max_fifo;
                            live.fifo.drain(..excess);
                        }
                    }
                    Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            for out_s in &mut pcm {
                if let Some(ls) = live.fifo.pop_front() {
                    *out_s += ls * live.gain;
                } else {
                    break;
                }
            }
        }

        for s in &mut pcm {
            *s = s.clamp(-1.0, 1.0);
        }
        pcm
    }

    /// Non-blocking drain of live taps (and secondary file audio) when there is no primary
    /// file audio stream (e.g. `clip.mkv audio=off + audio/playback as mp4`).
    fn drain_live_or_secondary_chunk(&mut self) -> Option<Vec<f32>> {
        let dst_ch = usize::from(self.target_channels);
        if let Some(first_live) = self.live_taps.first_mut() {
            loop {
                match first_live.sub.rx.try_recv() {
                    Ok(lc) => {
                        let mut conv = convert_interleaved_channels(
                            &lc.samples,
                            usize::from(lc.native_channels.max(1)),
                            dst_ch,
                        );
                        if lc.sample_rate_hz != self.sample_rate_hz {
                            conv = resample_interleaved_linear(
                                &conv,
                                dst_ch,
                                lc.sample_rate_hz,
                                self.sample_rate_hz,
                            );
                        }
                        let gain = first_live.gain;
                        for s in &mut conv {
                            *s *= gain;
                        }
                        // Mix any additional live taps
                        let max_fifo = (self.sample_rate_hz as usize) * dst_ch / 2;
                        for other in self.live_taps.iter_mut().skip(1) {
                            loop {
                                match other.sub.rx.try_recv() {
                                    Ok(oc) => {
                                        let mut oconv = convert_interleaved_channels(
                                            &oc.samples,
                                            usize::from(oc.native_channels.max(1)),
                                            dst_ch,
                                        );
                                        if oc.sample_rate_hz != self.sample_rate_hz {
                                            oconv = resample_interleaved_linear(
                                                &oconv,
                                                dst_ch,
                                                oc.sample_rate_hz,
                                                self.sample_rate_hz,
                                            );
                                        }
                                        other.fifo.extend(oconv);
                                        if other.fifo.len() > max_fifo {
                                            let excess = other.fifo.len() - max_fifo;
                                            other.fifo.drain(..excess);
                                        }
                                    }
                                    Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                                    Err(_) => break,
                                }
                            }
                            for out_s in &mut conv {
                                if let Some(os) = other.fifo.pop_front() {
                                    *out_s += os * other.gain;
                                } else {
                                    break;
                                }
                            }
                        }
                        for s in &mut conv {
                            *s = s.clamp(-1.0, 1.0);
                        }
                        return Some(conv);
                    }
                    Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(_) => return None,
                }
            }
        }
        None
    }

    fn into_live_mixer(self) -> Option<MultiTrackAudioMixer> {
        let mut iter = self.live_taps.into_iter();
        let primary = iter.next()?;
        let secondaries = iter.collect();
        Some(MultiTrackAudioMixer {
            primary,
            secondaries,
            sample_rate_hz: self.sample_rate_hz,
            target_channels: self.target_channels,
        })
    }
}

#[allow(clippy::large_enum_variant)]
enum VideoSourceRuntime {
    Screen {
        monitor_key: Option<String>,
        width: Option<u32>,
        mode: DisplayColorMode,
        interval: Duration,
        motion_filter: Option<AuthorizedRule<s2_spec::DisplayPreviewScalar>>,
        initial_raw: RawDisplayImage,
    },
    File {
        path: String,
        width: Option<u32>,
        mode: DisplayColorMode,
        initial_raw: RawDisplayImage,
        initial_sig: Option<(Option<SystemTime>, u64)>,
    },
}

fn emit_fmp4_video_chunk(
    muxer: &mut Fmp4Muxer,
    chunk: EncodedVideoChunk,
    seq: &mut u64,
    mime: &'static str,
    enc_label: &str,
    tx: &PipelineTx,
    stop: &AtomicBool,
) -> Result<bool, S2Error> {
    let sample = Fmp4Sample {
        data: chunk.avcc,
        duration: chunk.duration_90k.max(1),
        is_sync: chunk.is_keyframe,
    };
    let frag = muxer
        .video_fragment(&[sample])
        .map_err(S2Error::Adapter)?;
    *seq += 1;
    Ok(tx.send_chunk(
        MediaPipelineChunk {
            bytes: Arc::new(frag),
            is_keyframe: chunk.is_keyframe,
            seq: *seq,
            mime,
            encoder: enc_label.to_owned(),
        },
        stop,
    ))
}

#[allow(clippy::too_many_arguments)]
fn emit_fmp4_audio_frames(
    muxer: &mut Fmp4Muxer,
    frames: Vec<EncodedAudioChunk>,
    audio_is_keyframe: bool,
    seq: &mut u64,
    mime: &'static str,
    enc_label: &str,
    tx: &PipelineTx,
    stop: &AtomicBool,
) -> Result<bool, S2Error> {
    if frames.is_empty() {
        return Ok(true);
    }
    let samples: Vec<Fmp4Sample> = frames
        .into_iter()
        .map(|f| Fmp4Sample {
            data: f.data,
            duration: f.sample_count.max(1),
            is_sync: true,
        })
        .collect();
    let frag = muxer
        .audio_fragment(&samples)
        .map_err(S2Error::Adapter)?;
    *seq += 1;
    Ok(tx.send_chunk(
        MediaPipelineChunk {
            bytes: Arc::new(frag),
            is_keyframe: audio_is_keyframe,
            seq: *seq,
            mime,
            encoder: enc_label.to_owned(),
        },
        stop,
    ))
}

#[cfg(test)]
mod tests;
