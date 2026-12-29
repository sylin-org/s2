//! Typed Reactive Media Pipeline Spine (`SignalKind`, `PipelineSpec`, slot compatibility
//! checker, encoder session traits, reactive `file://` image watcher, and demand-activated
//! shared [`MediaPipelineHub`] fan-out).

use crate::adapter::{
    HardwareAccel, MediaAdapter, MediaFileOpenOptions, MediaFilePacket, MediaFileProbe,
    MediaFileReaderSession, S2Error, VideoEncodeOptions,
};
use crate::display::{
    DisplayCaptureSession, DisplayStreamPacket, RawDisplayImage, ScreenPhysicsTracker,
    encode_display_with_ladder,
};
use crate::dsp::{AudioTapHub, AudioTapSubscription, RawAudioChunk};
use crate::fmp4::{
    AacTrackConfig, Fmp4Muxer, Fmp4Sample, H264TrackConfig, f32_pcm_to_i16le_bytes,
    wav_streaming_header,
};
use futures_core::Stream;
use futures_util::stream;
use s2_spec::{S2OutputFormat, WireFormat};

use s2_spec::{
    AudioChannelLayout, AudioDirection, DisplayCaptureOptions, DisplayColorMode, DisplayCompression,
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

mod model;
pub use model::*;
mod encoders;
pub use encoders::*;
mod images;
pub use images::*;
mod wav;
pub use wav::*;
mod streams;
pub use streams::*;
mod inventory;
mod sink;
mod source;
mod worker;
use crate::graph::{
    AudioPacket, MediaGraph, MediaGraphRuntime, Node, NodeId, Packet, PassNode, PortKind, SinkNode,
    SourceNode, VideoPacket,
    passes::{MediaPass, ScalePass, align},
};
use inventory::Stats;
use sink::Output;
use source::Inputs;
pub use worker::ControlReader;
use worker::{Controls, start_worker};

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

// ============================================================================
// Demand-Activated Shared Media Pipeline Hub (`MediaPipelineHub`)
// ============================================================================

/// Flat specification identity for callers inspecting `PipelineSpec` values.
/// The hub keys workers by the full graph, including pass settings and edges.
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
    stats: Arc<Stats>,
    init_segment: Arc<Vec<u8>>,
    mime: &'static str,
    encoder: String,
    tx: SharedPipelineTx,
    force_keyframe: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    controls: Controls,
}

impl ActiveMediaPipeline {
    fn subscribe_rx(
        &self,
    ) -> Option<broadcast::Receiver<Arc<Result<MediaPipelineChunk, S2Error>>>> {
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
        if let Some(worker) = self.join.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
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
    pub rx: PipelineReceiver,
}

pub struct PipelineReceiver {
    inner: broadcast::Receiver<Arc<Result<MediaPipelineChunk, S2Error>>>,
    revision: Option<tokio::sync::watch::Receiver<()>>,
    closed: bool,
}

impl PipelineReceiver {
    fn new(inner: broadcast::Receiver<Arc<Result<MediaPipelineChunk, S2Error>>>) -> Self {
        Self {
            inner,
            revision: None,
            closed: false,
        }
    }

    pub fn closed(&self) -> bool {
        self.closed
            || self
                .revision
                .as_ref()
                .is_some_and(|r| r.has_changed().unwrap_or(true))
    }

    pub async fn recv(
        &mut self,
    ) -> Result<Arc<Result<MediaPipelineChunk, S2Error>>, broadcast::error::RecvError> {
        use broadcast::error::RecvError;
        if self.closed() {
            return Err(RecvError::Closed);
        }
        let Some(revision) = &mut self.revision else {
            return self.inner.recv().await;
        };
        tokio::select! {
            biased;
            _=revision.changed()=>{},
            result=self.inner.recv()=>{
                if matches!(revision.has_changed(),Ok(false)){return result;}
            }
        }
        self.closed = true;
        Err(RecvError::Closed)
    }
}

impl MediaPipelineSubscription {
    pub fn bind_revision(mut self, revision: tokio::sync::watch::Receiver<()>) -> Self {
        if self.rx.revision.is_none() {
            self.rx.revision = Some(revision);
        }
        self
    }

    /// Returns the number of concurrent subscribers sharing this running encoder pipeline.
    pub fn shared_subscriber_count(&self) -> usize {
        Arc::strong_count(&self._pipeline)
    }

    /// Update a host-supplied control. Such subscriptions are never shared.
    pub fn set_control(&self, source: NodeId, level: f32) -> Result<(), S2Error> {
        self._pipeline.controls.set(source, level)
    }

    /// Account for skipped output deliveries, including slow consumers.
    pub fn report_lag(&self, skipped: u64) {
        self._pipeline.stats.lagged(skipped);
    }

    /// Requests an immediate IDR keyframe from the shared video encoder (no-op for audio-only).
    pub fn request_keyframe(&self) {
        self._pipeline.force_keyframe.store(true, Ordering::Release);
        if let Some(worker) = &self._pipeline.join {
            worker.thread().unpark()
        }
    }
}

/// Live count of active demand-activated media/capture taps across a single engine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveTapSummary {
    pub audio_taps: usize,
    pub display_streams: usize,
    pub media_pipelines: usize,
    pub total: usize,
}

/// Demand-activated shared media pipeline hub multiplexing one live encoder/muxer worker per
/// identical graph across concurrent subscribers. Finite and externally driven graphs are private.
#[derive(Default)]
pub struct MediaPipelineHub {
    pipelines: Mutex<HashMap<String, Weak<ActiveMediaPipeline>>>,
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
        adapter: &Arc<dyn MediaAdapter>,
        audio_hub: &Arc<AudioTapHub>,
        spec: &PipelineSpec,
    ) -> Result<MediaPipelineSubscription, S2Error> {
        self.subscribe_graph(adapter, audio_hub, &spec.to_graph()?)
    }

    /// Acquire the graph once. Hosts must authorize every policy target before
    /// calling this adapter-level entry point, including for shared workers.
    pub fn subscribe_graph(
        &self,
        adapter: &Arc<dyn MediaAdapter>,
        audio_hub: &Arc<AudioTapHub>,
        graph: &MediaGraph,
    ) -> Result<MediaPipelineSubscription, S2Error> {
        self.subscribe_observed(adapter, audio_hub, graph, None)
    }

    /// Bind an authorized, subscription-local OS signal reader. Hosts can
    /// instead set external controls manually with `set_control`.
    pub fn subscribe_observed(
        &self,
        adapter: &Arc<dyn MediaAdapter>,
        audio_hub: &Arc<AudioTapHub>,
        graph: &MediaGraph,
        reader: Option<ControlReader>,
    ) -> Result<MediaPipelineSubscription, S2Error> {
        let runtime = MediaGraphRuntime::new(graph.clone())?;
        let finite = graph.is_finite();
        let private = finite
            || graph.take.is_some()
            || graph.within.is_some()
            || graph
                .nodes
                .iter()
                .any(|n| matches!(n, Node::Source(SourceNode::ExternalControl { .. })));
        // Include pass settings, topology and exact input identities in the key.
        // Hold admission through creation to avoid simultaneous first starts.
        let key = serde_json::to_string(graph).map_err(|e| S2Error::Adapter(e.to_string()))?;
        let mut admission = (!private).then(|| {
            self.pipelines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if let Some(guard) = &mut admission {
            guard.retain(|_, weak| weak.strong_count() > 0);
            if let Some(existing) = guard.get(&key).and_then(Weak::upgrade)
                && let Some(rx) = existing.subscribe_rx()
            {
                let sub = MediaPipelineSubscription {
                    init_segment: existing.init_segment.clone(),
                    mime: existing.mime,
                    encoder: existing.encoder.clone(),
                    _pipeline: existing,
                    rx: PipelineReceiver::new(rx),
                };
                sub.request_keyframe();
                return Ok(sub);
            }
        }
        let (tx, rx) = broadcast::channel::<Arc<Result<MediaPipelineChunk, S2Error>>>(
            PIPELINE_CHANNEL_CAPACITY,
        );
        let shared_tx: SharedPipelineTx = Arc::new(Mutex::new(Some(tx.clone())));
        let worker_tx = PipelineTx::new(tx, Arc::clone(&shared_tx), finite);
        let force_keyframe = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let stats = Arc::new(Stats::new(&runtime));
        let controls = Controls::new(graph, reader.is_some());
        let observations = worker::Observations {
            controls: controls.clone(),
            reader,
            stats: stats.clone(),
        };
        let (init_segment, mime, encoder, join_handle) = start_worker(
            adapter.clone(),
            audio_hub,
            runtime,
            worker_tx,
            force_keyframe.clone(),
            stop.clone(),
            observations,
        )?;

        let init_arc = Arc::new(init_segment);
        let pipeline = Arc::new(ActiveMediaPipeline {
            init_segment: Arc::clone(&init_arc),
            mime,
            encoder: encoder.clone(),
            tx: shared_tx,
            force_keyframe,
            stop,
            join: Some(join_handle),
            stats,
            controls,
        });

        if let Some(guard) = &mut admission {
            guard.insert(key, Arc::downgrade(&pipeline));
        } else {
            let mut finite = self
                .finite_pipelines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            finite.retain(|weak| weak.strong_count() > 0);
            finite.push(Arc::downgrade(&pipeline));
        }

        Ok(MediaPipelineSubscription {
            _pipeline: pipeline,
            init_segment: init_arc,
            mime,
            encoder,
            rx: PipelineReceiver::new(rx),
        })
    }
}

// ============================================================================
// Worker Builders Inside `MediaPipelineHub`
// ============================================================================

type WorkerLaunchResult = Result<(Vec<u8>, &'static str, String, JoinHandle<()>), S2Error>;

#[cfg(test)]
mod tests;
