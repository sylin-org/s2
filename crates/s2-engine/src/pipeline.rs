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
use linqr_wire::{WireLimits, WireQuery};
use s2_spec::{
    AudioChannelLayout, AudioDirection, DisplayCaptureOptions, DisplayColorMode,
    DisplayCompression,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// Default video capture interval when none is specified (`30 Hz` ~= 33.3ms).
pub fn default_pipeline_video_interval() -> Duration {
    Duration::from_micros(33_333)
}

/// Default audio track linear gain (`1.0`).
pub const fn default_pipeline_audio_gain() -> f32 {
    1.0
}

fn default_audio_direction() -> AudioDirection {
    AudioDirection::Playback
}

const fn default_true() -> bool {
    true
}

/// Polling interval used to detect on-disk modifications for reactive `FileImage` sources.
pub const FILE_IMAGE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Heartbeat interval emitting a lightweight VFR IDR frame for static/reactive `FileImage + Audio` MP4 streams.
const STATIC_IMAGE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);

const PIPELINE_MOTION_LIMITS: WireLimits = WireLimits {
    default_take: 16,
    max_take: 16,
};

mod duration_us {
    use super::*;

    pub fn serialize<S: Serializer>(dur: &Duration, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_u64(dur.as_micros().min(u64::MAX as u128) as u64)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Duration, D::Error> {
        let us = u64::deserialize(de)?;
        Ok(Duration::from_micros(us))
    }
}

mod opt_duration_ms {
    use super::*;

    pub fn serialize<S: Serializer>(dur: &Option<Duration>, ser: S) -> Result<S::Ok, S::Error> {
        match dur {
            Some(d) => ser.serialize_some(&(d.as_millis().min(u64::MAX as u128) as u64)),
            None => ser.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Duration>, D::Error> {
        let ms = Option::<u64>::deserialize(de)?;
        Ok(ms.map(Duration::from_millis))
    }
}

// ============================================================================
// Typed Signal & Media Pipeline Model
// ============================================================================

/// Fundamental media/telemetry signal type carried by a pipeline source track.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    Image,
    Video,
    Audio,
    Records,
}

impl SignalKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Records => "records",
        }
    }
}

impl fmt::Display for SignalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Bitset-like bundle of media/telemetry signals carried by a single pipeline source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SignalSet {
    #[serde(default)]
    pub visual: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub records: bool,
}

impl SignalSet {
    pub const EMPTY: Self = Self {
        visual: false,
        audio: false,
        records: false,
    };
    pub const IMAGE: Self = Self {
        visual: true,
        audio: false,
        records: false,
    };
    pub const AUDIO: Self = Self {
        visual: false,
        audio: true,
        records: false,
    };
    pub const AV: Self = Self {
        visual: true,
        audio: true,
        records: false,
    };
    pub const RECORDS: Self = Self {
        visual: false,
        audio: false,
        records: true,
    };

    pub const fn has_visual(self) -> bool {
        self.visual
    }

    pub const fn has_audio(self) -> bool {
        self.audio
    }

    pub const fn is_bundled_av(self) -> bool {
        self.visual && self.audio
    }

    pub const fn is_empty(self) -> bool {
        !self.visual && !self.audio && !self.records
    }
}

/// Typed source track participating in a composed [`PipelineSpec`].
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineSource {
    ScreenCapture {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        monitor_key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        width: Option<u32>,
        #[serde(default)]
        mode: DisplayColorMode,
        #[serde(with = "duration_us", default = "default_pipeline_video_interval")]
        interval: Duration,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        motion_filter: Option<WireQuery>,
    },
    FileImage {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        width: Option<u32>,
        #[serde(default)]
        mode: DisplayColorMode,
    },
    FileMedia {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        width: Option<u32>,
        #[serde(default)]
        mode: DisplayColorMode,
        #[serde(default = "default_true")]
        video_enabled: bool,
        #[serde(default = "default_true")]
        audio_enabled: bool,
        #[serde(default = "default_pipeline_audio_gain")]
        gain: f32,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        channels: Option<AudioChannelLayout>,
        #[serde(default)]
        loop_media: bool,
        #[serde(default)]
        signals: SignalSet,
    },
    Audio {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        device_key: Option<String>,
        #[serde(default = "default_audio_direction")]
        direction: AudioDirection,
        #[serde(default = "default_pipeline_audio_gain")]
        gain: f32,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        channels: Option<AudioChannelLayout>,
    },
}

impl PipelineSource {
    /// Returns the static primary [`SignalKind`] produced by this source track.
    pub const fn signal_kind(&self) -> SignalKind {
        match self {
            Self::ScreenCapture { .. } | Self::FileImage { .. } => SignalKind::Image,
            Self::FileMedia {
                video_enabled,
                audio_enabled,
                signals,
                ..
            } => {
                if signals.visual && *video_enabled {
                    SignalKind::Video
                } else if signals.audio && *audio_enabled {
                    SignalKind::Audio
                } else {
                    SignalKind::Video
                }
            }
            Self::Audio { .. } => SignalKind::Audio,
        }
    }

    /// Returns the effective [`SignalSet`] carried by this source track after applying
    /// per-track `video=on|off` / `audio=on|off` switches.
    pub const fn signal_set(&self) -> SignalSet {
        match self {
            Self::ScreenCapture { .. } | Self::FileImage { .. } => SignalSet::IMAGE,
            Self::Audio { .. } => SignalSet::AUDIO,
            Self::FileMedia {
                video_enabled,
                audio_enabled,
                signals,
                ..
            } => SignalSet {
                visual: signals.visual && *video_enabled,
                audio: signals.audio && *audio_enabled,
                records: false,
            },
        }
    }

    /// Returns the canonical policy namespace evaluated for this source track.
    ///
    /// - `ScreenCapture` -> `system.display.capture[/<id>]` (Local)
    /// - `FileImage` / `FileMedia` -> `system.file.read` (strictly Local)
    /// - `Audio` -> `system.audio.devices.recording[/<id>]` for recording (Local),
    ///   else `system.audio.spectrum` (Mesh)
    pub fn policy_target(&self) -> String {
        match self {
            Self::ScreenCapture { monitor_key, .. } => match monitor_key {
                Some(id) => format!("system.display.capture/{id}"),
                None => "system.display.capture".to_owned(),
            },
            Self::FileImage { .. } | Self::FileMedia { .. } => "system.file.read".to_owned(),
            Self::Audio {
                device_key,
                direction,
                ..
            } => match (device_key, direction) {
                (Some(id), AudioDirection::Recording) => {
                    format!("system.audio.devices.recording/{id}")
                }
                (None, AudioDirection::Recording) => "system.audio.devices.recording".to_owned(),
                (_, AudioDirection::Playback) => "system.audio.spectrum".to_owned(),
            },
        }
    }
}

/// Declarative, type-checked reactive media pipeline specification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PipelineSpec {
    pub sources: Vec<PipelineSource>,
    pub output: S2OutputFormat,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub take: Option<usize>,
    #[serde(with = "opt_duration_ms", skip_serializing_if = "Option::is_none", default)]
    pub within: Option<Duration>,
    #[serde(default)]
    pub hw: HardwareAccel,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub bitrate_kbps: Option<u32>,
}

impl PipelineSpec {
    /// Returns EVERY participating source's policy namespace (deduplicated, preserving order)
    /// so callers enforce `min(ring(source_i))` across all composed tracks.
    pub fn policy_targets(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.sources.len());
        for src in &self.sources {
            let target = src.policy_target();
            if !out.contains(&target) {
                out.push(target);
            }
        }
        out
    }

    /// Validates track signal sets against output sink slots.
    pub fn validate(&self) -> Result<(), S2Error> {
        validate_pipeline_slots(self)
    }

    /// Returns `true` when this pipeline is driven exclusively by finite (non-looping) file media
    /// (optionally paired with a static `FileImage`) and has no infinite live capture sources.
    pub fn is_finite(&self) -> bool {
        let has_finite_file_media = self.sources.iter().any(|s| {
            matches!(
                s,
                PipelineSource::FileMedia {
                    loop_media: false,
                    ..
                }
            )
        });
        let has_infinite_source = self.sources.iter().any(|s| {
            matches!(
                s,
                PipelineSource::ScreenCapture { .. }
                    | PipelineSource::Audio { .. }
                    | PipelineSource::FileMedia {
                        loop_media: true,
                        ..
                    }
            )
        });
        has_finite_file_media && !has_infinite_source
    }

    /// Returns `Some((path, width, mode))` when this pipeline is a single reactive `FileImage`
    /// targeting an image/MJPEG output sink.
    pub fn single_file_image(&self) -> Option<(&str, Option<u32>, DisplayColorMode)> {
        if self.sources.len() != 1 {
            return None;
        }
        match (&self.sources[0], self.output) {
            (
                PipelineSource::FileImage { path, width, mode },
                S2OutputFormat::ImagePng
                | S2OutputFormat::ImageJpeg
                | S2OutputFormat::Wire(WireFormat::MultipartMixedReplace),
            ) => Some((path.as_str(), *width, *mode)),
            _ => None,
        }
    }

    /// Returns `Some((path, width, mode, loop_media))` when this pipeline is a single
    /// video-bearing `FileMedia` source targeting an image/MJPEG output sink.
    pub fn single_file_media_visual(
        &self,
    ) -> Option<(&str, Option<u32>, DisplayColorMode, bool)> {
        if self.sources.len() != 1 {
            return None;
        }
        match (&self.sources[0], self.output) {
            (
                PipelineSource::FileMedia {
                    path,
                    width,
                    mode,
                    video_enabled: true,
                    loop_media,
                    signals,
                    ..
                },
                S2OutputFormat::ImagePng
                | S2OutputFormat::ImageJpeg
                | S2OutputFormat::Wire(WireFormat::MultipartMixedReplace),
            ) if signals.visual => Some((path.as_str(), *width, *mode, *loop_media)),
            _ => None,
        }
    }
}

fn describe_provided_signals(
    image_count: usize,
    video_count: usize,
    audio_count: usize,
    record_count: usize,
) -> String {
    let mut parts = Vec::new();
    let visual_count = image_count + video_count;
    if visual_count > 0 {
        let label = match (image_count > 0, video_count > 0) {
            (true, false) => "Image",
            (false, true) => "Video",
            _ => "Image/Video",
        };
        parts.push(format!(
            "{visual_count} {label} {}",
            if visual_count == 1 { "track" } else { "tracks" }
        ));
    }
    if audio_count > 0 {
        parts.push(format!(
            "{audio_count} Audio {}",
            if audio_count == 1 { "track" } else { "tracks" }
        ));
    }
    if record_count > 0 {
        parts.push(format!(
            "{record_count} Records {}",
            if record_count == 1 { "track" } else { "tracks" }
        ));
    }
    if parts.is_empty() {
        "0 tracks".to_owned()
    } else {
        parts.join(" + ")
    }
}

fn compatible_sinks_hint(
    visual_count: usize,
    audio_count: usize,
    pure_visual_count: usize,
    pure_audio_count: usize,
) -> String {
    if visual_count > 1 {
        return "At most 1 Image/video track is supported per pipeline; remove extra visual tracks or disable video on one with `video=off` (multiple Audio tracks auto-mix cleanly into `as wav`, `as aac`, `as mp3`, or `as mp4`).".into();
    }
    match (visual_count, audio_count) {
        (0, a) if a >= 1 => {
            "Compatible sinks for Audio tracks: `as wav`, `as aac`, `as mp3`, or `as mp4`.".into()
        }
        (1, 0) => {
            "Compatible sinks for a single visual track: `as mjpeg` (`multipart/x-mixed-replace`), `as png`, `as jpeg`, or `as mp4`.".into()
        }
        (1, a) if a >= 1 && pure_visual_count == 0 && pure_audio_count == 0 => {
            "Compatible sinks for a bundled A+V media file: `as mp4` (both), `as wav`/`as aac`/`as mp3` (audio-only), or `as mjpeg`/`as png`/`as jpeg` (video-only).".into()
        }
        (1, a) if a >= 1 => {
            "Compatible sinks for composed Image/Video + Audio tracks: `as mp4` (`video/mp4`).".into()
        }
        _ => "Provide at least one visual (`screen.capture`, image/video file) or Audio (`audio`, `audio/mic`, `.wav`) source.".into(),
    }
}

/// Pre-flight slot compatibility type-checker validating [`PipelineSpec::sources`] against [`PipelineSpec::output`].
pub fn validate_pipeline_slots(spec: &PipelineSpec) -> Result<(), S2Error> {
    if spec.sources.is_empty() {
        return Err(S2Error::Parse {
            message: "media pipeline requires at least one source track".into(),
            hint: "Specify an Image/Video source (`screen.capture`, `'.\\pic.jpg'`, `'.\\clip.mkv'`) and/or Audio source (`audio`, `audio/mic`, `'.\\song.wav'`) followed by `as <format>`.".into(),
        });
    }

    let mut image_count = 0usize;
    let mut video_count = 0usize;
    let mut audio_count = 0usize;
    let mut record_count = 0usize;
    let mut pure_visual_count = 0usize;
    let mut pure_audio_count = 0usize;

    for src in &spec.sources {
        let sig = src.signal_set();
        if sig.is_empty() {
            return Err(S2Error::Parse {
                message: "media pipeline track has no enabled visual or audio signals".into(),
                hint: "Remove `video=off` or `audio=off`, or choose a source that provides an active track.".into(),
            });
        }
        if sig.has_visual() {
            if matches!(src, PipelineSource::FileMedia { .. }) {
                video_count += 1;
            } else {
                image_count += 1;
            }
            if !sig.has_audio() {
                pure_visual_count += 1;
            }
        }
        if sig.has_audio() {
            audio_count += 1;
            if !sig.has_visual() {
                pure_audio_count += 1;
            }
        }
        if sig.records {
            record_count += 1;
        }
    }

    let visual_count = image_count + video_count;
    let provided = describe_provided_signals(image_count, video_count, audio_count, record_count);
    let hint = compatible_sinks_hint(
        visual_count,
        audio_count,
        pure_visual_count,
        pure_audio_count,
    );
    let mime = spec.output.as_mime();

    match spec.output {
        S2OutputFormat::AudioWav | S2OutputFormat::AudioAac | S2OutputFormat::AudioMp3 => {
            if audio_count >= 1 && pure_visual_count == 0 && record_count == 0 {
                Ok(())
            } else {
                Err(S2Error::Parse {
                    message: format!(
                        "pipeline slot mismatch: sink `{mime}` requires >= 1 Audio track and 0 non-bundled Image tracks, but received {provided}"
                    ),
                    hint,
                })
            }
        }
        S2OutputFormat::ImagePng
        | S2OutputFormat::ImageJpeg
        | S2OutputFormat::Wire(WireFormat::MultipartMixedReplace) => {
            if visual_count == 1 && pure_audio_count == 0 && record_count == 0 {
                Ok(())
            } else {
                Err(S2Error::Parse {
                    message: format!(
                        "pipeline slot mismatch: sink `{mime}` requires exactly 1 visual track and 0 non-bundled Audio tracks, but received {provided}"
                    ),
                    hint,
                })
            }
        }
        S2OutputFormat::VideoMp4 => {
            if visual_count > 1 {
                Err(S2Error::Parse {
                    message: format!(
                        "pipeline slot conflict: sink `{mime}` supports at most 1 visual track (0..=1 Visual + 0..=N Audio), but received {provided}"
                    ),
                    hint,
                })
            } else if visual_count + audio_count == 0 || record_count > 0 {
                Err(S2Error::Parse {
                    message: format!(
                        "pipeline slot mismatch: sink `{mime}` requires 0..=1 Visual and 0..=N Audio tracks (at least 1 total), but received {provided}"
                    ),
                    hint,
                })
            } else {
                Ok(())
            }
        }
        S2OutputFormat::Wire(_) | S2OutputFormat::TextPlain | S2OutputFormat::TextAnsi => {
            Err(S2Error::Parse {
                message: format!(
                    "pipeline slot mismatch: format `{mime}` is not a compatible media sink for {provided}"
                ),
                hint,
            })
        }
    }
}

// ============================================================================
// Media Encoder Session Traits (Implemented by Platform Adapters)
// ============================================================================

/// Encoded H.264 video access unit in AVCC length-prefixed format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedVideoChunk {
    pub avcc: Vec<u8>,
    pub is_keyframe: bool,
    pub duration_90k: u32,
}

/// Stateful hardware/OS video encoder session (e.g. Windows Media Foundation H.264 MFT).
pub trait VideoEncoderSession: Send {
    fn encoder_name(&self) -> &'static str;
    fn track_config(&self) -> H264TrackConfig;
    fn encode_rgb(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        duration_90k: u32,
        force_keyframe: bool,
    ) -> Result<Option<EncodedVideoChunk>, S2Error>;
    fn flush(&mut self) -> Result<Vec<EncodedVideoChunk>, S2Error> {
        Ok(Vec::new())
    }
}

/// Encoded audio frame chunk (raw AAC-LC access unit or MP3 frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedAudioChunk {
    pub data: Vec<u8>,
    pub sample_count: u32,
}

/// Stateful hardware/OS audio encoder session (e.g. Windows MFT AAC / ffmpeg MP3).
pub trait AudioEncoderSession: Send {
    fn encoder_name(&self) -> &'static str;
    fn track_config(&self) -> AacTrackConfig;
    fn encode_pcm(
        &mut self,
        interleaved_f32: &[f32],
        gain: f32,
    ) -> Result<Vec<EncodedAudioChunk>, S2Error>;
    fn flush(&mut self) -> Result<Vec<EncodedAudioChunk>, S2Error> {
        Ok(Vec::new())
    }
}

// ============================================================================
// File Path Normalization & Portable PPM (P6) Image Decoder
// ============================================================================

/// Strips `file://` / `file:///` / `file:\\` URI prefixes to yield a host filesystem path.
pub fn normalize_file_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"))
        .or_else(|| trimmed.strip_prefix("file:\\\\"))
        .or_else(|| trimmed.strip_prefix("FILE:\\\\"))
    {
        // `file:///C:/dir/pic.jpg` -> `C:/dir/pic.jpg`
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            return rest[1..].to_owned();
        }
        return rest.to_owned();
    }
    trimmed.to_owned()
}

/// Decodes a binary Netpbm P6 (`.ppm`) image byte buffer into [`RawDisplayImage`].
pub fn decode_ppm_p6_bytes(label: &str, bytes: &[u8]) -> Result<RawDisplayImage, S2Error> {
    let mut pos = 0usize;
    let next_token = |pos: &mut usize| -> Option<String> {
        loop {
            while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                *pos += 1;
            }
            if *pos < bytes.len() && bytes[*pos] == b'#' {
                while *pos < bytes.len() && bytes[*pos] != b'\n' {
                    *pos += 1;
                }
                continue;
            }
            break;
        }
        let start = *pos;
        while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b'#' {
            *pos += 1;
        }
        if *pos == start {
            None
        } else {
            String::from_utf8(bytes[start..*pos].to_vec()).ok()
        }
    };

    let magic = next_token(&mut pos).ok_or_else(|| {
        S2Error::Adapter(format!("invalid PPM image `{label}`: missing P6 header"))
    })?;
    if magic != "P6" {
        return Err(S2Error::Adapter(format!(
            "unsupported PPM magic `{magic}` in `{label}` (expected `P6` binary RGB)"
        )));
    }
    let width: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .filter(|&v: &u32| v > 0)
        .ok_or_else(|| S2Error::Adapter(format!("invalid PPM width in `{label}`")))?;
    let height: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .filter(|&v: &u32| v > 0)
        .ok_or_else(|| S2Error::Adapter(format!("invalid PPM height in `{label}`")))?;
    let maxval: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| S2Error::Adapter(format!("invalid PPM maxval in `{label}`")))?;
    if maxval != 255 {
        return Err(S2Error::Adapter(format!(
            "unsupported PPM maxval `{maxval}` in `{label}` (expected 255)"
        )));
    }

    // Consume the single mandatory whitespace byte after maxval before raw RGB data.
    if pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }

    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| S2Error::Adapter(format!("PPM dimensions overflow in `{label}`")))?;

    if bytes.len().saturating_sub(pos) < expected {
        return Err(S2Error::Adapter(format!(
            "truncated PPM pixel payload in `{label}`: expected {expected} RGB bytes, found {}",
            bytes.len().saturating_sub(pos)
        )));
    }

    Ok(RawDisplayImage {
        monitor_id: Path::new(label)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(label)
            .to_owned(),
        width,
        height,
        native_width: width,
        native_height: height,
        rgb: bytes[pos..pos + expected].to_vec(),
    })
}

/// Reads and decodes a binary `.ppm` (P6) image from disk.
pub fn decode_ppm_p6_file(path: &str) -> Result<RawDisplayImage, S2Error> {
    let normalized = normalize_file_path(path);
    let bytes = fs::read(&normalized)
        .map_err(|e| S2Error::Adapter(format!("failed to read image file `{normalized}`: {e}")))?;
    decode_ppm_p6_bytes(&normalized, &bytes)
}

// ============================================================================
// Pure-Rust Portable RIFF/WAVE (`.wav`) Media Reader
// ============================================================================

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WavSampleFormat {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

impl WavSampleFormat {
    const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Pcm32 | Self::Float32 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct WavHeaderInfo {
    sample_rate_hz: u32,
    channels: u16,
    block_align: usize,
    sample_format: WavSampleFormat,
    data_offset: u64,
    data_size: u64,
}

/// Returns `true` if `normalized_path` has a `.wav`/`.wave` extension or begins with `RIFF....WAVE`.
pub(crate) fn is_wav_file_candidate(normalized_path: &str) -> bool {
    let low = normalized_path.to_ascii_lowercase();
    if low.ends_with(".wav") || low.ends_with(".wave") {
        return true;
    }
    if let Ok(mut file) = fs::File::open(normalized_path) {
        let mut hdr = [0u8; 12];
        if file.read_exact(&mut hdr).is_ok() && &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"WAVE" {
            return true;
        }
    }
    false
}

fn parse_wav_header<R: Read + Seek>(
    label: &str,
    reader: &mut R,
    file_len: u64,
) -> Result<WavHeaderInfo, S2Error> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| S2Error::Adapter(format!("failed to seek WAV file `{label}`: {e}")))?;

    let mut riff = [0u8; 12];
    reader
        .read_exact(&mut riff)
        .map_err(|e| S2Error::Adapter(format!("invalid WAV header in `{label}`: {e}")))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(S2Error::Adapter(format!(
            "unsupported audio container `{label}`: missing RIFF/WAVE header"
        )));
    }

    let mut fmt_info: Option<(u32, u16, usize, WavSampleFormat)> = None;
    let mut data_info: Option<(u64, u64)> = None;

    loop {
        let mut chunk_hdr = [0u8; 8];
        match reader.read_exact(&mut chunk_hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => {
                return Err(S2Error::Adapter(format!(
                    "failed reading WAV chunk header in `{label}`: {e}"
                )));
            }
        }
        let chunk_id = &chunk_hdr[0..4];
        let chunk_size = u32::from_le_bytes([
            chunk_hdr[4],
            chunk_hdr[5],
            chunk_hdr[6],
            chunk_hdr[7],
        ]);
        let payload_pos = reader
            .stream_position()
            .map_err(|e| S2Error::Adapter(format!("failed to get WAV position in `{label}`: {e}")))?;

        if chunk_id == b"fmt " {
            if chunk_size < 16 {
                return Err(S2Error::Adapter(format!(
                    "invalid WAV `fmt ` chunk size ({chunk_size}) in `{label}`"
                )));
            }
            let to_read = (chunk_size as usize).min(64);
            let mut fmt_buf = vec![0u8; to_read];
            reader
                .read_exact(&mut fmt_buf)
                .map_err(|e| S2Error::Adapter(format!("truncated WAV `fmt ` chunk in `{label}`: {e}")))?;

            let format_tag = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            let channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
            let sample_rate_hz =
                u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            let raw_block_align = u16::from_le_bytes([fmt_buf[12], fmt_buf[13]]);
            let bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);

            if channels == 0 || channels > 8 {
                return Err(S2Error::Adapter(format!(
                    "unsupported WAV channel count `{channels}` in `{label}` (expected 1..=8)"
                )));
            }
            if sample_rate_hz == 0 {
                return Err(S2Error::Adapter(format!(
                    "invalid WAV sample rate `0` in `{label}`"
                )));
            }

            let effective_tag = if format_tag == 0xFFFE {
                if fmt_buf.len() < 40 {
                    return Err(S2Error::Adapter(format!(
                        "truncated WAVE_FORMAT_EXTENSIBLE `fmt ` chunk in `{label}`"
                    )));
                }
                let subformat = &fmt_buf[24..40];
                if subformat == KSDATAFORMAT_SUBTYPE_PCM {
                    1u16
                } else if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    3u16
                } else {
                    return Err(S2Error::Adapter(format!(
                        "unsupported WAVE_FORMAT_EXTENSIBLE subformat in `{label}` (expected PCM or IEEE float)"
                    )));
                }
            } else {
                format_tag
            };

            let sample_format = match (effective_tag, bits_per_sample) {
                (1, 16) => WavSampleFormat::Pcm16,
                (1, 24) => WavSampleFormat::Pcm24,
                (1, 32) => WavSampleFormat::Pcm32,
                (3, 32) => WavSampleFormat::Float32,
                (tag, bits) => {
                    return Err(S2Error::Adapter(format!(
                        "unsupported WAV audio format tag `0x{tag:04X}` with {bits}-bit samples in `{label}` (supported: PCM 16/24/32-bit and IEEE float 32-bit)"
                    )));
                }
            };

            let min_align = usize::from(channels) * sample_format.bytes_per_sample();
            let block_align = usize::from(raw_block_align).max(min_align);
            fmt_info = Some((sample_rate_hz, channels, block_align, sample_format));

            let pad = u64::from(chunk_size & 1);
            let next_pos = payload_pos.saturating_add(u64::from(chunk_size)).saturating_add(pad);
            if next_pos <= file_len {
                reader
                    .seek(SeekFrom::Start(next_pos))
                    .map_err(|e| S2Error::Adapter(format!("failed seeking WAV in `{label}`: {e}")))?;
            } else {
                break;
            }
        } else if chunk_id == b"data" {
            let avail = file_len.saturating_sub(payload_pos);
            let data_size = if chunk_size == u32::MAX || u64::from(chunk_size) > avail {
                avail
            } else {
                u64::from(chunk_size)
            };
            data_info = Some((payload_pos, data_size));
            if fmt_info.is_some() {
                break;
            }
            let pad = u64::from(chunk_size & 1);
            let next_pos = payload_pos.saturating_add(data_size).saturating_add(pad);
            if next_pos <= file_len {
                reader
                    .seek(SeekFrom::Start(next_pos))
                    .map_err(|e| S2Error::Adapter(format!("failed seeking WAV in `{label}`: {e}")))?;
            } else {
                break;
            }
        } else {
            let pad = u64::from(chunk_size & 1);
            let next_pos = payload_pos.saturating_add(u64::from(chunk_size)).saturating_add(pad);
            if next_pos > file_len {
                break;
            }
            reader
                .seek(SeekFrom::Start(next_pos))
                .map_err(|e| S2Error::Adapter(format!("failed skipping WAV chunk in `{label}`: {e}")))?;
        }
    }

    let (sample_rate_hz, channels, block_align, sample_format) = fmt_info.ok_or_else(|| {
        S2Error::Adapter(format!("invalid WAV file `{label}`: missing `fmt ` chunk"))
    })?;
    let (data_offset, data_size) = data_info.ok_or_else(|| {
        S2Error::Adapter(format!("invalid WAV file `{label}`: missing `data` chunk"))
    })?;

    Ok(WavHeaderInfo {
        sample_rate_hz,
        channels,
        block_align,
        sample_format,
        data_offset,
        data_size,
    })
}

/// Probes a RIFF/WAVE `.wav` audio file in pure Rust without external codecs.
pub fn probe_wav_file(path: &str) -> Result<MediaFileProbe, S2Error> {
    let normalized = normalize_file_path(path);
    let file = fs::File::open(&normalized)
        .map_err(|e| S2Error::Adapter(format!("failed to open WAV file `{normalized}`: {e}")))?;
    let file_len = file
        .metadata()
        .map_err(|e| S2Error::Adapter(format!("failed to stat WAV file `{normalized}`: {e}")))?
        .len();
    let mut reader = BufReader::new(file);
    let hdr = parse_wav_header(&normalized, &mut reader, file_len)?;

    Ok(MediaFileProbe {
        has_video: false,
        has_audio: true,
        width: None,
        height: None,
        fps: None,
        sample_rate_hz: Some(hdr.sample_rate_hz),
        channels: Some(hdr.channels),
        backend: "rust/wav-reader".to_owned(),
    })
}

struct WavMediaReader {
    label: String,
    probe: MediaFileProbe,
    reader: BufReader<fs::File>,
    header: WavHeaderInfo,
    remaining_bytes: u64,
    want_audio: bool,
    loop_media: bool,
    frames_per_chunk: usize,
    chunk_duration: Duration,
    next_emit: Option<Instant>,
    raw_buf: Vec<u8>,
}

impl MediaFileReaderSession for WavMediaReader {
    fn probe(&self) -> &MediaFileProbe {
        &self.probe
    }

    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error> {
        if !self.want_audio {
            return Ok(MediaFilePacket::EndOfStream);
        }
        let bpf = self.header.block_align as u64;
        if bpf == 0 {
            return Ok(MediaFilePacket::EndOfStream);
        }

        if self.remaining_bytes < bpf {
            if self.loop_media && self.header.data_size >= bpf {
                self.reader
                    .seek(SeekFrom::Start(self.header.data_offset))
                    .map_err(|e| {
                        S2Error::Adapter(format!("failed to rewind WAV `{}`: {e}", self.label))
                    })?;
                self.remaining_bytes = self.header.data_size;
            } else {
                return Ok(MediaFilePacket::EndOfStream);
            }
        }

        // Smooth 1x real-time pacing when looping live broadcasts; unthrottled for finite transcodes.
        if self.loop_media {
            let now = Instant::now();
            if let Some(target) = self.next_emit {
                if target > now {
                    std::thread::sleep(target.duration_since(now));
                }
                let after = Instant::now();
                if after.duration_since(target) > Duration::from_millis(120) {
                    self.next_emit = Some(after + self.chunk_duration);
                } else {
                    self.next_emit = Some(target + self.chunk_duration);
                }
            } else {
                self.next_emit = Some(now + self.chunk_duration);
            }
        }

        let max_bytes = (self.frames_per_chunk * self.header.block_align) as u64;
        let to_read_raw = self.remaining_bytes.min(max_bytes);
        let frames_to_read = (to_read_raw / bpf) as usize;
        if frames_to_read == 0 {
            return Ok(MediaFilePacket::EndOfStream);
        }
        let bytes_to_read = frames_to_read * self.header.block_align;
        self.raw_buf.resize(bytes_to_read, 0);

        let mut filled = 0usize;
        while filled < bytes_to_read {
            match self.reader.read(&mut self.raw_buf[filled..bytes_to_read]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(S2Error::Adapter(format!(
                        "failed reading WAV audio data from `{}`: {e}",
                        self.label
                    )));
                }
            }
        }

        let complete_frames = filled / self.header.block_align;
        let consumed = complete_frames * self.header.block_align;
        self.remaining_bytes = self.remaining_bytes.saturating_sub(consumed as u64);

        if complete_frames == 0 {
            if self.loop_media && self.header.data_size >= bpf {
                self.reader
                    .seek(SeekFrom::Start(self.header.data_offset))
                    .map_err(|e| {
                        S2Error::Adapter(format!("failed to rewind WAV `{}`: {e}", self.label))
                    })?;
                self.remaining_bytes = self.header.data_size;
                return self.next_packet();
            }
            return Ok(MediaFilePacket::EndOfStream);
        }

        let channels = usize::from(self.header.channels);
        let bps = self.header.sample_format.bytes_per_sample();
        let mut samples = Vec::with_capacity(complete_frames * channels);

        for frame_idx in 0..complete_frames {
            let frame_base = frame_idx * self.header.block_align;
            for ch in 0..channels {
                let off = frame_base + ch * bps;
                let sample = match self.header.sample_format {
                    WavSampleFormat::Pcm16 => {
                        let v = i16::from_le_bytes([self.raw_buf[off], self.raw_buf[off + 1]]);
                        (f32::from(v) / 32768.0).clamp(-1.0, 1.0)
                    }
                    WavSampleFormat::Pcm24 => {
                        let b0 = i32::from(self.raw_buf[off]);
                        let b1 = i32::from(self.raw_buf[off + 1]) << 8;
                        let b2 = i32::from(self.raw_buf[off + 2]) << 16;
                        let signed = ((b0 | b1 | b2) << 8) >> 8;
                        ((signed as f32) / 8_388_608.0).clamp(-1.0, 1.0)
                    }
                    WavSampleFormat::Pcm32 => {
                        let v = i32::from_le_bytes([
                            self.raw_buf[off],
                            self.raw_buf[off + 1],
                            self.raw_buf[off + 2],
                            self.raw_buf[off + 3],
                        ]);
                        ((v as f64 / 2_147_483_648.0) as f32).clamp(-1.0, 1.0)
                    }
                    WavSampleFormat::Float32 => {
                        let v = f32::from_le_bytes([
                            self.raw_buf[off],
                            self.raw_buf[off + 1],
                            self.raw_buf[off + 2],
                            self.raw_buf[off + 3],
                        ]);
                        if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) }
                    }
                };
                samples.push(sample);
            }
        }

        Ok(MediaFilePacket::AudioChunk(RawAudioChunk {
            device_id: self.label.clone(),
            sample_rate_hz: self.header.sample_rate_hz,
            native_channels: self.header.channels.clamp(1, 8) as u8,
            samples,
        }))
    }
}

/// Opens a pure-Rust streaming `.wav` media reader emitting ~20 ms [`RawAudioChunk`] packets.
pub fn open_wav_media_reader(
    opts: MediaFileOpenOptions,
) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
    let normalized = normalize_file_path(&opts.path);
    let file = fs::File::open(&normalized)
        .map_err(|e| S2Error::Adapter(format!("failed to open WAV file `{normalized}`: {e}")))?;
    let file_len = file
        .metadata()
        .map_err(|e| S2Error::Adapter(format!("failed to stat WAV file `{normalized}`: {e}")))?
        .len();
    let mut reader = BufReader::new(file);
    let header = parse_wav_header(&normalized, &mut reader, file_len)?;
    reader
        .seek(SeekFrom::Start(header.data_offset))
        .map_err(|e| S2Error::Adapter(format!("failed to seek WAV data in `{normalized}`: {e}")))?;

    let frames_per_chunk = ((header.sample_rate_hz as usize) / 50).max(1);
    let chunk_duration = Duration::from_micros(
        ((frames_per_chunk as u64) * 1_000_000) / u64::from(header.sample_rate_hz.max(1)),
    );

    let probe = MediaFileProbe {
        has_video: false,
        has_audio: true,
        width: None,
        height: None,
        fps: None,
        sample_rate_hz: Some(header.sample_rate_hz),
        channels: Some(header.channels),
        backend: "rust/wav-reader".to_owned(),
    };

    Ok(Box::new(WavMediaReader {
        label: normalized,
        probe,
        reader,
        header,
        remaining_bytes: header.data_size,
        want_audio: opts.want_audio,
        loop_media: opts.loop_media,
        frames_per_chunk,
        chunk_duration,
        next_emit: None,
        raw_buf: Vec::with_capacity(frames_per_chunk * header.block_align),
    }))
}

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
    filter: Option<&WireQuery>,
) -> Result<bool, S2Error> {
    let Some(wq) = filter else {
        return Ok(true);
    };
    if wq.filter.is_none() {
        return Ok(true);
    }
    let filter_query = WireQuery {
        filter: wq.filter.clone(),
        ..WireQuery::default()
    };
    let scalar = vec![packet.frame.to_scalar()];
    let matched = filter_query
        .execute_sync(&scalar, None, PIPELINE_MOTION_LIMITS)
        .map_err(|e| S2Error::Query {
            domain: "system.display.capture".into(),
            message: e.to_string(),
            hint: "Check display motion filter fields (motion, changed_pct, luma).".into(),
        })?;
    Ok(!matched.is_empty())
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
// Reactive File Image Stream (`watch '.\pic.jpg' as mjpeg`)
// ============================================================================

struct FileImageStreamState {
    adapter: Arc<dyn PlatformAdapter>,
    path: String,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
    take: Option<usize>,
    deadline: Option<tokio::time::Instant>,
    emitted: usize,
    last_sig: Option<(Option<SystemTime>, u64)>,
    tracker: ScreenPhysicsTracker,
    initialized: bool,
    done: bool,
}

/// Streams a reactive [`DisplayStreamPacket`] feed backed by a local image file on disk.
///
/// Decodes immediately on start (honoring `width` and `mode`), then polls file metadata
/// `(modified, len)` every `250ms` and re-decodes **only** when the file changes on disk
/// (0% CPU when unchanged).
pub fn stream_file_image_raw(
    adapter: Arc<dyn PlatformAdapter>,
    path: String,
    width: Option<u32>,
    mode: DisplayColorMode,
    prefer_jpeg: bool,
    take: Option<usize>,
    within: Option<Duration>,
) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
    let normalized_path = normalize_file_path(&path);
    let opts = DisplayCaptureOptions {
        width,
        mode,
        compression: DisplayCompression::Auto,
    };
    let deadline = within.map(|d| tokio::time::Instant::now() + d);

    let init = FileImageStreamState {
        adapter,
        path: normalized_path,
        opts,
        prefer_jpeg,
        take,
        deadline,
        emitted: 0,
        last_sig: None,
        tracker: ScreenPhysicsTracker::new(),
        initialized: false,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        loop {
            if st.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            if st.initialized {
                let mut wait_dur = FILE_IMAGE_POLL_INTERVAL;
                if let Some(dl) = st.deadline {
                    let now = tokio::time::Instant::now();
                    if now >= dl {
                        return None;
                    }
                    wait_dur = wait_dur.min(dl.saturating_duration_since(now));
                }
                tokio::time::sleep(wait_dur).await;

                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }

                let sig = file_signature(&st.path);
                if sig.is_none() || sig == st.last_sig {
                    continue;
                }
                st.last_sig = sig;
            } else {
                st.initialized = true;
                st.last_sig = file_signature(&st.path);
            }

            let adapter_ref = Arc::clone(&st.adapter);
            let path_ref = st.path.clone();
            let decoded = tokio::task::spawn_blocking(move || adapter_ref.decode_image_file(&path_ref))
                .await
                .map_err(|e| S2Error::Adapter(format!("file image decode task join error: {e}")))
                .and_then(|r| r);

            match decoded {
                Ok(raw) => {
                    let packet = st.tracker.process_encoded(
                        st.adapter.as_ref(),
                        &raw,
                        st.opts,
                        st.prefer_jpeg,
                        now_epoch_ms(),
                        false,
                    );
                    st.emitted += 1;
                    return Some((Ok(packet), st));
                }
                Err(err) => {
                    st.done = true;
                    return Some((Err(err), st));
                }
            }
        }
    }))
}

struct FileMediaRawStreamState {
    adapter: Arc<dyn PlatformAdapter>,
    rx: tokio::sync::mpsc::Receiver<Result<RawDisplayImage, S2Error>>,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
    take: Option<usize>,
    deadline: Option<tokio::time::Instant>,
    emitted: usize,
    tracker: ScreenPhysicsTracker,
    done: bool,
}

/// Streams a [`DisplayStreamPacket`] feed (MJPEG / PNG / JPEG) extracted from a local
/// multi-track video file (`FileMedia` with `want_video = true, want_audio = false`).
#[allow(clippy::too_many_arguments)]
pub fn stream_file_media_raw(
    adapter: Arc<dyn PlatformAdapter>,
    path: String,
    width: Option<u32>,
    mode: DisplayColorMode,
    loop_media: bool,
    prefer_jpeg: bool,
    take: Option<usize>,
    within: Option<Duration>,
) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
    let normalized_path = normalize_file_path(&path);
    let opts = DisplayCaptureOptions {
        width,
        mode,
        compression: DisplayCompression::Auto,
    };
    let deadline = within.map(|d| tokio::time::Instant::now() + d);
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<RawDisplayImage, S2Error>>(8);

    let reader_adapter = Arc::clone(&adapter);
    let open_opts = MediaFileOpenOptions {
        path: normalized_path,
        want_video: true,
        want_audio: false,
        target_width: width,
        color_mode: mode,
        loop_media,
    };
    std::thread::spawn(move || {
        let mut reader = match reader_adapter.open_media_file(open_opts) {
            Ok(r) => r,
            Err(err) => {
                let _ = tx.blocking_send(Err(err));
                return;
            }
        };
        loop {
            match reader.next_packet() {
                Ok(MediaFilePacket::VideoFrame { image, .. }) => {
                    if tx.blocking_send(Ok(image)).is_err() {
                        break;
                    }
                }
                Ok(MediaFilePacket::AudioChunk(_)) => continue,
                Ok(MediaFilePacket::EndOfStream) => break,
                Err(err) => {
                    let _ = tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });

    let init = FileMediaRawStreamState {
        adapter,
        rx,
        opts,
        prefer_jpeg,
        take,
        deadline,
        emitted: 0,
        tracker: ScreenPhysicsTracker::new(),
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        if st.take.is_some_and(|max| st.emitted >= max) {
            return None;
        }
        let next_item = if let Some(dl) = st.deadline {
            let now = tokio::time::Instant::now();
            if now >= dl {
                return None;
            }
            match tokio::time::timeout(dl.saturating_duration_since(now), st.rx.recv()).await {
                Ok(item) => item,
                Err(_) => return None,
            }
        } else {
            st.rx.recv().await
        };

        match next_item {
            Some(Ok(raw)) => {
                let packet = st.tracker.process_encoded(
                    st.adapter.as_ref(),
                    &raw,
                    st.opts,
                    st.prefer_jpeg,
                    now_epoch_ms(),
                    false,
                );
                st.emitted += 1;
                Some((Ok(packet), st))
            }
            Some(Err(err)) => {
                st.done = true;
                Some((Err(err), st))
            }
            None => None,
        }
    }))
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

fn start_audio_wav_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let file_audio_sources = extract_file_audio_sources(spec);
    let live_audio_sources = extract_audio_sources(spec);
    let mime = S2OutputFormat::AudioWav.as_mime();
    let encoder = "rust/wav".to_owned();
    let enc_label = encoder.clone();

    if !file_audio_sources.is_empty() {
        let primary_spec = &file_audio_sources[0];
        let mut primary_reader = adapter.open_media_file(MediaFileOpenOptions {
            path: primary_spec.path.clone(),
            want_video: false,
            want_audio: true,
            target_width: None,
            color_mode: DisplayColorMode::Rgb,
            loop_media: primary_spec.loop_media,
        })?;
        let probe = primary_reader.probe().clone();
        if !probe.has_audio {
            return Err(S2Error::Adapter(format!(
                "media file `{}` contains no audio stream",
                primary_spec.path
            )));
        }
        let sample_rate_hz = probe.sample_rate_hz.unwrap_or(48_000).max(8_000);
        let explicit_ch = file_audio_sources
            .iter()
            .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
            .or_else(|| {
                live_audio_sources
                    .iter()
                    .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
            });
        let target_channels = explicit_ch
            .unwrap_or_else(|| usize::from(probe.channels.unwrap_or(2).max(1)))
            .clamp(1, 8) as u16;
        let primary_gain = primary_spec.gain;

        let mut aux = AuxAudioMixer::open(
            adapter,
            audio_hub,
            &file_audio_sources[1..],
            &live_audio_sources,
            sample_rate_hz,
            target_channels,
        )?;
        let init_segment = wav_streaming_header(sample_rate_hz, target_channels);

        let join = std::thread::Builder::new()
            .name("s2-pipeline-file-wav".to_owned())
            .spawn(move || {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match primary_reader.next_packet() {
                        Ok(MediaFilePacket::AudioChunk(chunk)) => {
                            let pcm = aux.mix_primary(&chunk, primary_gain);
                            let bytes = f32_pcm_to_i16le_bytes(&pcm, 1.0);
                            if !bytes.is_empty() {
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(bytes),
                                        is_keyframe: true,
                                        seq,
                                        mime,
                                        encoder: enc_label.clone(),
                                    },
                                    &stop,
                                ) {
                                    return;
                                }
                            }
                        }
                        Ok(MediaFilePacket::VideoFrame { .. }) => {}
                        Ok(MediaFilePacket::EndOfStream) => break,
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                // If live audio tracks remain after a finite file finishes, keep streaming live tracks.
                if !stop.load(Ordering::Relaxed)
                    && let Some(mut live_mixer) = aux.into_live_mixer()
                {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        while !stop.load(Ordering::Relaxed) {
                            match tokio::time::timeout(
                                Duration::from_millis(50),
                                live_mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = live_mixer.mix_primary_chunk(&chunk);
                                    let bytes = f32_pcm_to_i16le_bytes(&pcm, eff_gain);
                                    if !bytes.is_empty() {
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: Arc::new(bytes),
                                                is_keyframe: true,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &stop,
                                        ) {
                                            break;
                                        }
                                    }
                                }
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => continue,
                            }
                        }
                    });
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn file wav worker: {e}")))?;

        return Ok((init_segment, mime, encoder, join));
    }

    let mut mixer = MultiTrackAudioMixer::open(audio_hub, adapter, &live_audio_sources)?;
    let init_segment = wav_streaming_header(mixer.sample_rate_hz, mixer.target_channels);

    let join = std::thread::Builder::new()
        .name("s2-pipeline-wav".to_owned())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match tokio::time::timeout(
                        Duration::from_millis(50),
                        mixer.primary.sub.rx.recv(),
                    )
                    .await
                    {
                        Ok(Ok(chunk)) => {
                            let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                            let bytes = f32_pcm_to_i16le_bytes(&pcm, eff_gain);
                            if !bytes.is_empty() {
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(bytes),
                                        is_keyframe: true,
                                        seq,
                                        mime,
                                        encoder: enc_label.clone(),
                                    },
                                    &stop,
                                ) {
                                    break;
                                }
                            }
                        }
                        Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                        Ok(Err(broadcast::error::RecvError::Closed)) => break,
                        Err(_) => continue,
                    }
                }
            });
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn wav pipeline worker: {e}")))?;

    Ok((init_segment, mime, encoder, join))
}

fn start_audio_encoded_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    is_mp3: bool,
    tx: PipelineTx,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let file_audio_sources = extract_file_audio_sources(spec);
    let live_audio_sources = extract_audio_sources(spec);
    let mime = if is_mp3 {
        S2OutputFormat::AudioMp3.as_mime()
    } else {
        S2OutputFormat::AudioAac.as_mime()
    };

    if !file_audio_sources.is_empty() {
        let primary_spec = &file_audio_sources[0];
        let mut primary_reader = adapter.open_media_file(MediaFileOpenOptions {
            path: primary_spec.path.clone(),
            want_video: false,
            want_audio: true,
            target_width: None,
            color_mode: DisplayColorMode::Rgb,
            loop_media: primary_spec.loop_media,
        })?;
        let probe = primary_reader.probe().clone();
        if !probe.has_audio {
            return Err(S2Error::Adapter(format!(
                "media file `{}` contains no audio stream",
                primary_spec.path
            )));
        }
        let sample_rate = probe.sample_rate_hz.unwrap_or(48_000).max(8_000);
        let explicit_ch = file_audio_sources
            .iter()
            .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
            .or_else(|| {
                live_audio_sources
                    .iter()
                    .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
            });
        let channels = explicit_ch
            .unwrap_or_else(|| usize::from(probe.channels.unwrap_or(2).max(1)))
            .clamp(1, 8) as u16;
        let primary_gain = primary_spec.gain;

        let mut aux = AuxAudioMixer::open(
            adapter,
            audio_hub,
            &file_audio_sources[1..],
            &live_audio_sources,
            sample_rate,
            channels,
        )?;
        let mut enc = if is_mp3 {
            adapter.open_mp3_encoder(sample_rate, channels)?
        } else {
            adapter.open_aac_encoder(sample_rate, channels)?
        };
        let encoder = enc.encoder_name().to_owned();
        let enc_label = encoder.clone();

        let join = std::thread::Builder::new()
            .name(if is_mp3 {
                "s2-pipeline-file-mp3".to_owned()
            } else {
                "s2-pipeline-file-aac".to_owned()
            })
            .spawn(move || {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match primary_reader.next_packet() {
                        Ok(MediaFilePacket::AudioChunk(chunk)) => {
                            let pcm = aux.mix_primary(&chunk, primary_gain);
                            match enc.encode_pcm(&pcm, 1.0) {
                                Ok(frames) => {
                                    for frame in frames {
                                        if frame.data.is_empty() {
                                            continue;
                                        }
                                        let payload = if is_mp3 {
                                            frame.data
                                        } else {
                                            ensure_adts_frame(&frame.data, sample_rate, channels)
                                        };
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: Arc::new(payload),
                                                is_keyframe: true,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &stop,
                                        ) {
                                            return;
                                        }
                                    }
                                }
                                Err(err) => {
                                    tx.send_err(err);
                                    return;
                                }
                            }
                        }
                        Ok(MediaFilePacket::VideoFrame { .. }) => {}
                        Ok(MediaFilePacket::EndOfStream) => break,
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                // If live audio tracks remain after a finite file finishes, keep streaming live tracks.
                if !stop.load(Ordering::Relaxed)
                    && let Some(mut live_mixer) = aux.into_live_mixer()
                {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        while !stop.load(Ordering::Relaxed) {
                            match tokio::time::timeout(
                                Duration::from_millis(50),
                                live_mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = live_mixer.mix_primary_chunk(&chunk);
                                    match enc.encode_pcm(&pcm, eff_gain) {
                                        Ok(frames) => {
                                            for frame in frames {
                                                if frame.data.is_empty() {
                                                    continue;
                                                }
                                                let payload = if is_mp3 {
                                                    frame.data
                                                } else {
                                                    ensure_adts_frame(
                                                        &frame.data,
                                                        sample_rate,
                                                        channels,
                                                    )
                                                };
                                                seq += 1;
                                                if !tx.send_chunk(
                                                    MediaPipelineChunk {
                                                        bytes: Arc::new(payload),
                                                        is_keyframe: true,
                                                        seq,
                                                        mime,
                                                        encoder: enc_label.clone(),
                                                    },
                                                    &stop,
                                                ) {
                                                    return;
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            return;
                                        }
                                    }
                                }
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => continue,
                            }
                        }
                    });
                    return;
                }

                if let Ok(flushed) = enc.flush() {
                    for frame in flushed {
                        if frame.data.is_empty() {
                            continue;
                        }
                        let payload = if is_mp3 {
                            frame.data
                        } else {
                            ensure_adts_frame(&frame.data, sample_rate, channels)
                        };
                        seq += 1;
                        if !tx.send_chunk(
                            MediaPipelineChunk {
                                bytes: Arc::new(payload),
                                is_keyframe: true,
                                seq,
                                mime,
                                encoder: enc_label.clone(),
                            },
                            &stop,
                        ) {
                            break;
                        }
                    }
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn file audio worker: {e}")))?;

        return Ok((Vec::new(), mime, encoder, join));
    }

    let mut mixer = MultiTrackAudioMixer::open(audio_hub, adapter, &live_audio_sources)?;
    let mut enc = if is_mp3 {
        adapter.open_mp3_encoder(mixer.sample_rate_hz, mixer.target_channels)?
    } else {
        adapter.open_aac_encoder(mixer.sample_rate_hz, mixer.target_channels)?
    };

    let encoder = enc.encoder_name().to_owned();
    let enc_label = encoder.clone();
    let sample_rate = mixer.sample_rate_hz;
    let channels = mixer.target_channels;

    let join = std::thread::Builder::new()
        .name(if is_mp3 {
            "s2-pipeline-mp3".to_owned()
        } else {
            "s2-pipeline-aac".to_owned()
        })
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match tokio::time::timeout(
                        Duration::from_millis(50),
                        mixer.primary.sub.rx.recv(),
                    )
                    .await
                    {
                        Ok(Ok(chunk)) => {
                            let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                            match enc.encode_pcm(&pcm, eff_gain) {
                                Ok(frames) => {
                                    for frame in frames {
                                        if frame.data.is_empty() {
                                            continue;
                                        }
                                        let payload = if is_mp3 {
                                            frame.data
                                        } else {
                                            ensure_adts_frame(&frame.data, sample_rate, channels)
                                        };
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: Arc::new(payload),
                                                is_keyframe: true,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &stop,
                                        ) {
                                            return;
                                        }
                                    }
                                }
                                Err(err) => {
                                    tx.send_err(err);
                                    break;
                                }
                            }
                        }
                        Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                        Ok(Err(broadcast::error::RecvError::Closed)) => break,
                        Err(_) => continue,
                    }
                }
            });
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn audio pipeline worker: {e}")))?;

    Ok((Vec::new(), mime, encoder, join))
}

fn start_image_pipeline_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let prefer_jpeg = spec.output.prefers_jpeg();
    let mime = spec.output.as_mime();

    let source = spec.sources[0].clone();
    match source {
        PipelineSource::FileImage { path, width, mode } => {
            let norm_path = normalize_file_path(&path);
            let opts = DisplayCaptureOptions {
                width,
                mode,
                compression: DisplayCompression::Auto,
            };
            let initial_raw = adapter.decode_image_file(&norm_path)?;
            let initial_enc =
                encode_display_with_ladder(adapter.as_ref(), &initial_raw, opts, prefer_jpeg);
            let encoder = initial_enc.encoder.clone();
            let init_sig = file_signature(&norm_path);
            let worker_adapter = Arc::clone(adapter);
            let initial_bytes = Arc::new(initial_enc.bytes);
            let enc_label = encoder.clone();

            let join = std::thread::Builder::new()
                .name("s2-pipeline-file-img".to_owned())
                .spawn(move || {
                    let mut seq = 1u64;
                    if !tx.send_chunk(
                        MediaPipelineChunk {
                            bytes: initial_bytes,
                            is_keyframe: true,
                            seq,
                            mime,
                            encoder: enc_label.clone(),
                        },
                        &stop,
                    ) {
                        return;
                    }
                    let mut last_sig = init_sig;
                    while !stop.load(Ordering::Relaxed) {
                        for _ in 0..10 {
                            if stop.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        let cur_sig = file_signature(&norm_path);
                        if cur_sig.is_none() || cur_sig == last_sig {
                            continue;
                        }
                        last_sig = cur_sig;
                        match worker_adapter.decode_image_file(&norm_path) {
                            Ok(raw) => {
                                let encoded = encode_display_with_ladder(
                                    worker_adapter.as_ref(),
                                    &raw,
                                    opts,
                                    prefer_jpeg,
                                );
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(encoded.bytes),
                                        is_keyframe: true,
                                        seq,
                                        mime,
                                        encoder: encoded.encoder,
                                    },
                                    &stop,
                                ) {
                                    break;
                                }
                            }
                            Err(err) => {
                                tx.send_err(err);
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn file image pipeline worker: {e}"))
                })?;

            Ok((Vec::new(), mime, encoder, join))
        }
        PipelineSource::FileMedia {
            path,
            width,
            mode,
            loop_media,
            ..
        } => {
            let norm_path = normalize_file_path(&path);
            let probe = adapter.probe_media_file(&norm_path)?;
            if !probe.has_video {
                return Err(S2Error::Adapter(format!(
                    "media file `{norm_path}` contains no video stream"
                )));
            }
            let mut reader = adapter.open_media_file(MediaFileOpenOptions {
                path: norm_path.clone(),
                want_video: true,
                want_audio: false,
                target_width: width,
                color_mode: mode,
                loop_media,
            })?;
            let opts = DisplayCaptureOptions {
                width,
                mode,
                compression: DisplayCompression::Auto,
            };
            let first_raw = loop {
                match reader.next_packet()? {
                    MediaFilePacket::VideoFrame { image, .. } => break image,
                    MediaFilePacket::AudioChunk(_) => continue,
                    MediaFilePacket::EndOfStream => {
                        return Err(S2Error::Adapter(format!(
                            "media file `{norm_path}` yielded no video frames"
                        )));
                    }
                }
            };
            let initial_enc =
                encode_display_with_ladder(adapter.as_ref(), &first_raw, opts, prefer_jpeg);
            let encoder = initial_enc.encoder.clone();
            let initial_bytes = Arc::new(initial_enc.bytes);
            let worker_adapter = Arc::clone(adapter);
            let enc_label = encoder.clone();

            let join = std::thread::Builder::new()
                .name("s2-pipeline-file-vid-img".to_owned())
                .spawn(move || {
                    let mut seq = 1u64;
                    if !tx.send_chunk(
                        MediaPipelineChunk {
                            bytes: initial_bytes,
                            is_keyframe: true,
                            seq,
                            mime,
                            encoder: enc_label.clone(),
                        },
                        &stop,
                    ) {
                        return;
                    }
                    while !stop.load(Ordering::Relaxed) {
                        match reader.next_packet() {
                            Ok(MediaFilePacket::VideoFrame { image, .. }) => {
                                let encoded = encode_display_with_ladder(
                                    worker_adapter.as_ref(),
                                    &image,
                                    opts,
                                    prefer_jpeg,
                                );
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(encoded.bytes),
                                        is_keyframe: true,
                                        seq,
                                        mime,
                                        encoder: encoded.encoder,
                                    },
                                    &stop,
                                ) {
                                    break;
                                }
                            }
                            Ok(MediaFilePacket::AudioChunk(_)) => {}
                            Ok(MediaFilePacket::EndOfStream) => break,
                            Err(err) => {
                                tx.send_err(err);
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn file video image worker: {e}"))
                })?;

            Ok((Vec::new(), mime, encoder, join))
        }
        PipelineSource::ScreenCapture {
            monitor_key,
            width,
            mode,
            interval,
            motion_filter,
        } => {
            let opts = DisplayCaptureOptions {
                width,
                mode,
                compression: DisplayCompression::Auto,
            };
            let initial_raw = adapter.capture_display_screenshot(monitor_key.as_deref(), opts)?;
            let initial_enc =
                encode_display_with_ladder(adapter.as_ref(), &initial_raw, opts, prefer_jpeg);
            let encoder = initial_enc.encoder.clone();
            let worker_adapter = Arc::clone(adapter);
            let enc_label = encoder.clone();

            let join = std::thread::Builder::new()
                .name("s2-pipeline-screen-img".to_owned())
                .spawn(move || {
                    let mut tracker = ScreenPhysicsTracker::new();
                    let mut session: Option<Box<dyn DisplayCaptureSession>> =
                        match worker_adapter.open_display_session(monitor_key.as_deref(), opts) {
                            Some(Ok(s)) => Some(s),
                            _ => None,
                        };
                    let mut seq = 0u64;
                    let target_interval = interval.max(Duration::from_millis(8));
                    while !stop.load(Ordering::Relaxed) {
                        let raw_res = if let Some(sess) = session.as_mut() {
                            match sess.capture_next() {
                                Ok(Some(img)) => Ok(Some(img)),
                                Ok(None) => Ok(None),
                                Err(_) => {
                                    session = None;
                                    worker_adapter
                                        .capture_display_screenshot(monitor_key.as_deref(), opts)
                                        .map(Some)
                                }
                            }
                        } else {
                            worker_adapter
                                .capture_display_screenshot(monitor_key.as_deref(), opts)
                                .map(Some)
                        };

                        match raw_res {
                            Ok(Some(raw)) => {
                                let pkt = tracker.process_encoded(
                                    worker_adapter.as_ref(),
                                    &raw,
                                    opts,
                                    prefer_jpeg,
                                    now_epoch_ms(),
                                    false,
                                );
                                match matches_motion_filter(&pkt, motion_filter.as_ref()) {
                                    Ok(true) => {
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: pkt.raw_bytes,
                                                is_keyframe: true,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &stop,
                                        ) {
                                            break;
                                        }
                                    }
                                    Ok(false) => {}
                                    Err(err) => {
                                        tx.send_err(err);
                                        break;
                                    }
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                tx.send_err(err);
                                break;
                            }
                        }
                        let mut slept = Duration::ZERO;
                        while slept < target_interval && !stop.load(Ordering::Relaxed) {
                            let step = Duration::from_millis(5).min(target_interval - slept);
                            std::thread::sleep(step);
                            slept += step;
                        }
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn screen image pipeline worker: {e}"))
                })?;

            Ok((Vec::new(), mime, encoder, join))
        }
        PipelineSource::Audio { .. } => Err(S2Error::Parse {
            message: "audio source cannot drive an image pipeline worker".into(),
            hint: "Use `as wav`, `as aac`, `as mp3`, or `as mp4`.".into(),
        }),
    }
}

#[allow(clippy::large_enum_variant)]
enum VideoSourceRuntime {
    Screen {
        monitor_key: Option<String>,
        width: Option<u32>,
        mode: DisplayColorMode,
        interval: Duration,
        motion_filter: Option<WireQuery>,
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

#[allow(clippy::too_many_lines)]
fn start_file_media_mp4_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    force_keyframe: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let mime = S2OutputFormat::VideoMp4.as_mime();
    let live_audio_sources = extract_audio_sources(spec);

    let visual_idx = spec.sources.iter().position(|s| s.signal_set().has_visual());
    let visual_src = visual_idx.map(|i| spec.sources[i].clone());

    let extra_file_audio: Vec<FileAudioSourceSpec> = spec
        .sources
        .iter()
        .enumerate()
        .filter(|(idx, _)| Some(*idx) != visual_idx)
        .filter_map(|(_, src)| match src {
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
        .collect();

    // Case A: Visual source is a bundled `FileMedia` container (e.g. `clip.mkv`, `clip.mp4`).
    if let Some(PipelineSource::FileMedia {
        path,
        width,
        mode,
        video_enabled,
        audio_enabled,
        gain,
        channels,
        loop_media,
        signals,
    }) = visual_src
    {
        let norm_path = normalize_file_path(&path);
        let probe = adapter.probe_media_file(&norm_path)?;
        let want_video = video_enabled && probe.has_video;
        let want_audio = audio_enabled && signals.has_audio() && probe.has_audio;
        if !want_video && !want_audio && extra_file_audio.is_empty() && live_audio_sources.is_empty()
        {
            return Err(S2Error::Adapter(format!(
                "media file `{norm_path}` contains no usable video or audio streams"
            )));
        }

        let mut primary_reader = adapter.open_media_file(MediaFileOpenOptions {
            path: norm_path.clone(),
            want_video,
            want_audio,
            target_width: width,
            color_mode: mode,
            loop_media,
        })?;
        let active_probe = primary_reader.probe().clone();

        let mut encoder_parts: Vec<String> = Vec::new();
        let mut video_enc: Option<Box<dyn VideoEncoderSession>> = None;
        let mut video_cfg: Option<H264TrackConfig> = None;
        let mut primed_video_chunk: Option<EncodedVideoChunk> = None;
        let mut queued_first_video: Option<(RawDisplayImage, u64)> = None;
        let mut early_audio: VecDeque<RawAudioChunk> = VecDeque::new();
        let mut default_dur_90k: u32 = 3_000;

        if want_video {
            let mut first_video: Option<(RawDisplayImage, u64)> = None;
            loop {
                match primary_reader.next_packet()? {
                    MediaFilePacket::VideoFrame { image, pts_ms } => {
                        first_video = Some((prepare_image_rgb(&image, width, mode, true), pts_ms));
                        break;
                    }
                    MediaFilePacket::AudioChunk(c) => {
                        if want_audio {
                            early_audio.push_back(c);
                        }
                    }
                    MediaFilePacket::EndOfStream => break,
                }
            }

            if let Some((img, pts_ms)) = first_video {
                let fps = active_probe.fps.unwrap_or(30.0).round().clamp(1.0, 240.0) as u32;
                default_dur_90k = (90_000u32 / fps.max(1)).max(1);
                let mut enc = adapter.open_h264_encoder_with_options(VideoEncodeOptions {
                    width: img.width,
                    height: img.height,
                    fps,
                    bitrate_kbps: spec.bitrate_kbps,
                    hw: spec.hw,
                })?;
                encoder_parts.push(enc.encoder_name().to_owned());
                let mut cfg = enc.track_config();
                if cfg.sps.is_empty() || cfg.pps.is_empty() {
                    if let Some(chunk) =
                        enc.encode_rgb(&img.rgb, img.width, img.height, default_dur_90k, true)?
                    {
                        primed_video_chunk = Some(chunk);
                    }
                    cfg = enc.track_config();
                } else {
                    queued_first_video = Some((img, pts_ms));
                }
                video_cfg = Some(cfg);
                video_enc = Some(enc);
            }
        }

        let has_any_audio = want_audio || !extra_file_audio.is_empty() || !live_audio_sources.is_empty();
        let mut audio_enc: Option<Box<dyn AudioEncoderSession>> = None;
        let mut audio_cfg: Option<AacTrackConfig> = None;
        let mut aux_mixer: Option<AuxAudioMixer> = None;

        if has_any_audio {
            let explicit_ch = channels
                .and_then(AudioChannelLayout::channel_count)
                .or_else(|| {
                    extra_file_audio
                        .iter()
                        .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
                })
                .or_else(|| {
                    live_audio_sources
                        .iter()
                        .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
                });

            let (sample_rate_hz, native_ch) = if want_audio {
                (
                    active_probe.sample_rate_hz.unwrap_or(48_000).max(8_000),
                    usize::from(active_probe.channels.unwrap_or(2).max(1)),
                )
            } else if let Some(first_extra) = extra_file_audio.first() {
                let p = adapter.probe_media_file(&first_extra.path)?;
                (
                    p.sample_rate_hz.unwrap_or(48_000).max(8_000),
                    usize::from(p.channels.unwrap_or(2).max(1)),
                )
            } else {
                // Live audio only replacing container audio
                (48_000, 2)
            };

            let aux = AuxAudioMixer::open(
                adapter,
                audio_hub,
                &extra_file_audio,
                &live_audio_sources,
                sample_rate_hz,
                explicit_ch.unwrap_or(native_ch).clamp(1, 8) as u16,
            )?;
            let eff_rate = if !want_audio && extra_file_audio.is_empty() {
                aux.live_taps
                    .first()
                    .map_or(sample_rate_hz, |t| t.sub.info.sample_rate_hz.max(8_000))
            } else {
                aux.sample_rate_hz
            };
            let eff_ch = if !want_audio && extra_file_audio.is_empty() && explicit_ch.is_none() {
                aux.live_taps
                    .first()
                    .map_or(aux.target_channels, |t| {
                        u16::from(t.sub.info.native_channels.clamp(1, 8))
                    })
            } else {
                aux.target_channels
            };
            let mut aux = aux;
            aux.sample_rate_hz = eff_rate;
            aux.target_channels = eff_ch;

            let enc = adapter.open_aac_encoder(eff_rate, eff_ch)?;
            encoder_parts.push(enc.encoder_name().to_owned());
            audio_cfg = Some(enc.track_config());
            audio_enc = Some(enc);
            aux_mixer = Some(aux);
        }

        let mut muxer = Fmp4Muxer::new(video_cfg, audio_cfg)
            .map_err(|e| S2Error::Adapter(format!("failed to initialize fMP4 muxer: {e}")))?;
        let init_segment = muxer.init_segment();
        let encoder = if encoder_parts.is_empty() {
            "rust/fmp4-muxer".to_owned()
        } else {
            encoder_parts.join("+")
        };
        let enc_label = encoder.clone();
        let audio_only_stream = video_enc.is_none();

        let join = std::thread::Builder::new()
            .name("s2-pipeline-file-mp4".to_owned())
            .spawn(move || {
                let mut seq = 0u64;
                let mut last_pts_ms: Option<u64> = None;

                if let Some(chunk) = primed_video_chunk.take() {
                    match emit_fmp4_video_chunk(
                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                    ) {
                        Ok(true) => {}
                        Ok(false) => return,
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                if let (Some((img, pts_ms)), Some(v_enc)) =
                    (queued_first_video.take(), video_enc.as_mut())
                {
                    last_pts_ms = Some(pts_ms);
                    match v_enc.encode_rgb(&img.rgb, img.width, img.height, default_dur_90k, true) {
                        Ok(Some(chunk)) => {
                            match emit_fmp4_video_chunk(
                                &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                            ) {
                                Ok(true) => {}
                                Ok(false) => return,
                                Err(err) => {
                                    tx.send_err(err);
                                    return;
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                // Drain any early audio chunks captured while waiting for the first video frame.
                while let Some(c) = early_audio.pop_front() {
                    if let (Some(aux), Some(a_enc)) = (aux_mixer.as_mut(), audio_enc.as_mut()) {
                        let pcm = aux.mix_primary(&c, gain);
                        match a_enc.encode_pcm(&pcm, 1.0) {
                            Ok(frames) => {
                                match emit_fmp4_audio_frames(
                                    &mut muxer,
                                    frames,
                                    audio_only_stream,
                                    &mut seq,
                                    mime,
                                    &enc_label,
                                    &tx,
                                    &stop,
                                ) {
                                    Ok(true) => {}
                                    Ok(false) => return,
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }
                }

                while !stop.load(Ordering::Relaxed) {
                    match primary_reader.next_packet() {
                        Ok(MediaFilePacket::VideoFrame { image, pts_ms }) => {
                            if let Some(v_enc) = video_enc.as_mut() {
                                let dur_90k = last_pts_ms
                                    .and_then(|prev| pts_ms.checked_sub(prev))
                                    .filter(|&d| d > 0)
                                    .map(|ms| (ms.saturating_mul(90)).clamp(300, 900_000) as u32)
                                    .unwrap_or(default_dur_90k);
                                last_pts_ms = Some(pts_ms);
                                let prepped = prepare_image_rgb(&image, width, mode, true);
                                let want_kf = force_keyframe.swap(false, Ordering::AcqRel);
                                match v_enc.encode_rgb(
                                    &prepped.rgb,
                                    prepped.width,
                                    prepped.height,
                                    dur_90k,
                                    want_kf,
                                ) {
                                    Ok(Some(chunk)) => {
                                        match emit_fmp4_video_chunk(
                                            &mut muxer, chunk, &mut seq, mime, &enc_label, &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }

                            // If container audio is disabled (`audio=off`) and live audio is replacing it,
                            // drain ready live PCM chunks alongside video frames.
                            if !want_audio
                                && let (Some(aux), Some(a_enc)) =
                                    (aux_mixer.as_mut(), audio_enc.as_mut())
                            {
                                while let Some(pcm) = aux.drain_live_or_secondary_chunk() {
                                    match a_enc.encode_pcm(&pcm, 1.0) {
                                        Ok(frames) => {
                                            match emit_fmp4_audio_frames(
                                                &mut muxer,
                                                frames,
                                                false,
                                                &mut seq,
                                                mime,
                                                &enc_label,
                                                &tx,
                                                &stop,
                                            ) {
                                                Ok(true) => {}
                                                Ok(false) => return,
                                                Err(err) => {
                                                    tx.send_err(err);
                                                    return;
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                        Ok(MediaFilePacket::AudioChunk(chunk)) => {
                            if let (Some(aux), Some(a_enc)) =
                                (aux_mixer.as_mut(), audio_enc.as_mut())
                            {
                                let pcm = aux.mix_primary(&chunk, gain);
                                match a_enc.encode_pcm(&pcm, 1.0) {
                                    Ok(frames) => {
                                        match emit_fmp4_audio_frames(
                                            &mut muxer,
                                            frames,
                                            audio_only_stream,
                                            &mut seq,
                                            mime,
                                            &enc_label,
                                            &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }
                        }
                        Ok(MediaFilePacket::EndOfStream) => break,
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                // Flush video encoder on EOS
                if let Some(v_enc) = video_enc.as_mut()
                    && let Ok(flushed) = v_enc.flush()
                {
                    for chunk in flushed {
                        if !matches!(
                            emit_fmp4_video_chunk(
                                &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                            ),
                            Ok(true)
                        ) {
                            return;
                        }
                    }
                }

                // If live audio tracks exist after finite file EOS, keep streaming live audio.
                if !stop.load(Ordering::Relaxed)
                    && aux_mixer.as_ref().is_some_and(AuxAudioMixer::has_live_taps)
                    && let (Some(aux), Some(mut a_enc)) = (aux_mixer.take(), audio_enc.take())
                    && let Some(mut live_mixer) = aux.into_live_mixer()
                {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        while !stop.load(Ordering::Relaxed) {
                            match tokio::time::timeout(
                                Duration::from_millis(50),
                                live_mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = live_mixer.mix_primary_chunk(&chunk);
                                    match a_enc.encode_pcm(&pcm, eff_gain) {
                                        Ok(frames) => {
                                            if !matches!(
                                                emit_fmp4_audio_frames(
                                                    &mut muxer,
                                                    frames,
                                                    audio_only_stream,
                                                    &mut seq,
                                                    mime,
                                                    &enc_label,
                                                    &tx,
                                                    &stop,
                                                ),
                                                Ok(true)
                                            ) {
                                                break;
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => continue,
                            }
                        }
                    });
                    return;
                }

                // Flush audio encoder on finite EOS
                if let Some(a_enc) = audio_enc.as_mut()
                    && let Ok(flushed) = a_enc.flush()
                {
                    let _ = emit_fmp4_audio_frames(
                        &mut muxer,
                        flushed,
                        audio_only_stream,
                        &mut seq,
                        mime,
                        &enc_label,
                        &tx,
                        &stop,
                    );
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn file mp4 worker: {e}")))?;

        return Ok((init_segment, mime, encoder, join));
    }

    // Remaining cases: audio is driven by a `FileMedia` audio source, paired with:
    //   - `None` (audio-only FileMedia -> MP4)
    //   - `FileImage` (`cover.ppm + song.wav as mp4`)
    //   - `ScreenCapture` (`screen.capture + bgm.wav as mp4`)
    let primary_audio_spec = extra_file_audio.first().ok_or_else(|| {
        S2Error::Parse {
            message: "file media pipeline has no active visual or audio stream".into(),
            hint: "Check `video=off` / `audio=off` options on the media source.".into(),
        }
    })?;
    let mut primary_audio_reader = adapter.open_media_file(MediaFileOpenOptions {
        path: primary_audio_spec.path.clone(),
        want_video: false,
        want_audio: true,
        target_width: None,
        color_mode: DisplayColorMode::Rgb,
        loop_media: primary_audio_spec.loop_media,
    })?;
    let audio_probe = primary_audio_reader.probe().clone();
    if !audio_probe.has_audio {
        return Err(S2Error::Adapter(format!(
            "media file `{}` contains no audio stream",
            primary_audio_spec.path
        )));
    }
    let sample_rate_hz = audio_probe.sample_rate_hz.unwrap_or(48_000).max(8_000);
    let explicit_ch = extra_file_audio
        .iter()
        .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
        .or_else(|| {
            live_audio_sources
                .iter()
                .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
        });
    let target_channels = explicit_ch
        .unwrap_or_else(|| usize::from(audio_probe.channels.unwrap_or(2).max(1)))
        .clamp(1, 8) as u16;
    let primary_audio_gain = primary_audio_spec.gain;

    let mut aux_mixer = AuxAudioMixer::open(
        adapter,
        audio_hub,
        &extra_file_audio[1..],
        &live_audio_sources,
        sample_rate_hz,
        target_channels,
    )?;

    let mut encoder_parts: Vec<String> = Vec::new();
    let mut video_runtime: Option<VideoSourceRuntime> = None;
    let mut video_enc: Option<Box<dyn VideoEncoderSession>> = None;
    let mut video_cfg: Option<H264TrackConfig> = None;
    let mut primed_video_chunk: Option<EncodedVideoChunk> = None;

    if let Some(vsrc) = visual_src {
        let (rt_src, fps) = match vsrc {
            PipelineSource::FileImage { path, width, mode } => {
                let norm = normalize_file_path(&path);
                let sig = file_signature(&norm);
                let raw = adapter.decode_image_file(&norm)?;
                let prepped = prepare_image_rgb(&raw, width, mode, true);
                (
                    VideoSourceRuntime::File {
                        path: norm,
                        width,
                        mode,
                        initial_raw: prepped,
                        initial_sig: sig,
                    },
                    1,
                )
            }
            PipelineSource::ScreenCapture {
                monitor_key,
                width,
                mode,
                interval,
                motion_filter,
            } => {
                let opts = DisplayCaptureOptions {
                    width,
                    mode,
                    compression: DisplayCompression::Auto,
                };
                let raw = adapter.capture_display_screenshot(monitor_key.as_deref(), opts)?;
                let prepped = prepare_image_rgb(&raw, width, mode, true);
                let fps = (1_000_000.0 / (interval.as_micros().max(4_000) as f64))
                    .round()
                    .clamp(1.0, 240.0) as u32;
                (
                    VideoSourceRuntime::Screen {
                        monitor_key,
                        width,
                        mode,
                        interval: interval.max(Duration::from_millis(8)),
                        motion_filter,
                        initial_raw: prepped,
                    },
                    fps,
                )
            }
            PipelineSource::FileMedia { .. } | PipelineSource::Audio { .. } => unreachable!(),
        };

        let (w, h, first_rgb) = match &rt_src {
            VideoSourceRuntime::Screen { initial_raw, .. }
            | VideoSourceRuntime::File { initial_raw, .. } => {
                (initial_raw.width, initial_raw.height, &initial_raw.rgb)
            }
        };

        let mut enc = adapter.open_h264_encoder_with_options(VideoEncodeOptions {
            width: w,
            height: h,
            fps,
            bitrate_kbps: spec.bitrate_kbps,
            hw: spec.hw,
        })?;
        encoder_parts.push(enc.encoder_name().to_owned());
        let mut cfg = enc.track_config();
        if cfg.sps.is_empty() || cfg.pps.is_empty() {
            let dur_90k = (90_000u32 / fps.max(1)).max(1);
            if let Some(chunk) = enc.encode_rgb(first_rgb, w, h, dur_90k, true)? {
                primed_video_chunk = Some(chunk);
            }
            cfg = enc.track_config();
        }
        video_cfg = Some(cfg);
        video_enc = Some(enc);
        video_runtime = Some(rt_src);
    }

    let mut audio_enc = adapter.open_aac_encoder(sample_rate_hz, target_channels)?;
    encoder_parts.push(audio_enc.encoder_name().to_owned());
    let audio_cfg = Some(audio_enc.track_config());

    let mut muxer = Fmp4Muxer::new(video_cfg, audio_cfg)
        .map_err(|e| S2Error::Adapter(format!("failed to initialize fMP4 muxer: {e}")))?;
    let init_segment = muxer.init_segment();
    let encoder = if encoder_parts.is_empty() {
        "rust/fmp4-muxer".to_owned()
    } else {
        encoder_parts.join("+")
    };
    let enc_label = encoder.clone();
    let worker_adapter = Arc::clone(adapter);

    let join = std::thread::Builder::new()
        .name("s2-pipeline-file-av-mp4".to_owned())
        .spawn(move || {
            let mut seq = 0u64;

            if let Some(chunk) = primed_video_chunk.take() {
                match emit_fmp4_video_chunk(
                    &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                ) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(e) => {
                        tx.send_err(e);
                        return;
                    }
                }
            }

            match (video_runtime, video_enc) {
                // Case B: `FileImage` + `FileMedia` audio -> MP4 (`cover.ppm + song.wav as mp4`)
                (
                    Some(VideoSourceRuntime::File {
                        path,
                        width,
                        mode,
                        initial_raw,
                        initial_sig,
                    }),
                    Some(mut v_enc),
                ) => {
                    let mut current_img = initial_raw;
                    let mut last_sig = initial_sig;
                    let mut last_file_poll = Instant::now();

                    if seq == 0 {
                        match v_enc.encode_rgb(
                            &current_img.rgb,
                            current_img.width,
                            current_img.height,
                            90_000,
                            true,
                        ) {
                            Ok(Some(chunk)) => {
                                if !matches!(
                                    emit_fmp4_video_chunk(
                                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                                    ),
                                    Ok(true)
                                ) {
                                    return;
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }

                    let mut audio_frames_emitted = 0u64;
                    let mut next_heartbeat_frames = u64::from(sample_rate_hz);
                    let dst_ch = usize::from(target_channels.max(1));

                    while !stop.load(Ordering::Relaxed) {
                        match primary_audio_reader.next_packet() {
                            Ok(MediaFilePacket::AudioChunk(chunk)) => {
                                let pcm = aux_mixer.mix_primary(&chunk, primary_audio_gain);
                                let chunk_frames = (pcm.len() / dst_ch) as u64;
                                match audio_enc.encode_pcm(&pcm, 1.0) {
                                    Ok(frames) => {
                                        match emit_fmp4_audio_frames(
                                            &mut muxer,
                                            frames,
                                            false,
                                            &mut seq,
                                            mime,
                                            &enc_label,
                                            &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }

                                audio_frames_emitted =
                                    audio_frames_emitted.saturating_add(chunk_frames);
                                let now = Instant::now();
                                let mut file_changed = false;
                                if now.duration_since(last_file_poll) >= FILE_IMAGE_POLL_INTERVAL {
                                    last_file_poll = now;
                                    let cur_sig = file_signature(&path);
                                    if cur_sig.is_some() && cur_sig != last_sig {
                                        last_sig = cur_sig;
                                        if let Ok(raw) = worker_adapter.decode_image_file(&path) {
                                            current_img =
                                                prepare_image_rgb(&raw, width, mode, true);
                                            file_changed = true;
                                        }
                                    }
                                }

                                let kf_req = force_keyframe.swap(false, Ordering::AcqRel);
                                if file_changed
                                    || kf_req
                                    || audio_frames_emitted >= next_heartbeat_frames
                                {
                                    while audio_frames_emitted >= next_heartbeat_frames {
                                        next_heartbeat_frames =
                                            next_heartbeat_frames.saturating_add(u64::from(sample_rate_hz));
                                    }
                                    match v_enc.encode_rgb(
                                        &current_img.rgb,
                                        current_img.width,
                                        current_img.height,
                                        90_000,
                                        true,
                                    ) {
                                        Ok(Some(chunk)) => {
                                            if !matches!(
                                                emit_fmp4_video_chunk(
                                                    &mut muxer, chunk, &mut seq, mime, &enc_label,
                                                    &tx, &stop,
                                                ),
                                                Ok(true)
                                            ) {
                                                return;
                                            }
                                        }
                                        Ok(None) => {}
                                        Err(err) => {
                                            tx.send_err(err);
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(MediaFilePacket::VideoFrame { .. }) => {}
                            Ok(MediaFilePacket::EndOfStream) => break,
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }

                    if let Ok(flushed) = v_enc.flush() {
                        for chunk in flushed {
                            let _ = emit_fmp4_video_chunk(
                                &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                            );
                        }
                    }
                    if let Ok(flushed) = audio_enc.flush() {
                        let _ = emit_fmp4_audio_frames(
                            &mut muxer, flushed, false, &mut seq, mime, &enc_label, &tx, &stop,
                        );
                    }
                }

                // Case C: Live `ScreenCapture` + `FileMedia` audio -> MP4
                (
                    Some(VideoSourceRuntime::Screen {
                        monitor_key,
                        width,
                        mode,
                        interval,
                        motion_filter,
                        initial_raw,
                    }),
                    Some(mut v_enc),
                ) => {
                    let latest_frame: Arc<Mutex<Option<RawDisplayImage>>> =
                        Arc::new(Mutex::new(Some(initial_raw)));
                    let frame_dirty = Arc::new(AtomicBool::new(seq == 0));
                    let cap_stop = Arc::clone(&stop);
                    let cap_adapter = Arc::clone(&worker_adapter);
                    let cap_latest = Arc::clone(&latest_frame);
                    let cap_dirty = Arc::clone(&frame_dirty);
                    let opts = DisplayCaptureOptions {
                        width,
                        mode,
                        compression: DisplayCompression::Auto,
                    };

                    let cap_handle = std::thread::Builder::new()
                        .name("s2-pipeline-screen-fileaudio-cap".to_owned())
                        .spawn(move || {
                            let mut session: Option<Box<dyn DisplayCaptureSession>> =
                                match cap_adapter.open_display_session(monitor_key.as_deref(), opts)
                                {
                                    Some(Ok(s)) => Some(s),
                                    _ => None,
                                };
                            let mut tracker = ScreenPhysicsTracker::new();
                            while !cap_stop.load(Ordering::Relaxed) {
                                let raw_res = if let Some(sess) = session.as_mut() {
                                    match sess.capture_next() {
                                        Ok(Some(raw)) => Ok(Some(raw)),
                                        Ok(None) => Ok(None),
                                        Err(_) => {
                                            session = None;
                                            cap_adapter
                                                .capture_display_screenshot(
                                                    monitor_key.as_deref(),
                                                    opts,
                                                )
                                                .map(Some)
                                        }
                                    }
                                } else {
                                    cap_adapter
                                        .capture_display_screenshot(monitor_key.as_deref(), opts)
                                        .map(Some)
                                };
                                if let Ok(Some(raw)) = raw_res {
                                    let prepped = prepare_image_rgb(&raw, width, mode, true);
                                    let pass = if motion_filter.is_some() {
                                        let pkt = tracker.process_encoded(
                                            cap_adapter.as_ref(),
                                            &prepped,
                                            opts,
                                            false,
                                            now_epoch_ms(),
                                            false,
                                        );
                                        matches_motion_filter(&pkt, motion_filter.as_ref())
                                            .unwrap_or(true)
                                    } else {
                                        true
                                    };
                                    if pass {
                                        let mut g = cap_latest
                                            .lock()
                                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                                        *g = Some(prepped);
                                        cap_dirty.store(true, Ordering::Release);
                                    }
                                }
                                let mut slept = Duration::ZERO;
                                while slept < interval && !cap_stop.load(Ordering::Relaxed) {
                                    let step = Duration::from_millis(4).min(interval - slept);
                                    std::thread::sleep(step);
                                    slept += step;
                                }
                            }
                        })
                        .ok();

                    let dur_90k = ((interval.as_micros() * 90) / 1_000)
                        .clamp(1, u32::MAX as u128) as u32;
                    let mut audio_eof = false;
                    let mut first_video = seq == 0;

                    while !stop.load(Ordering::Relaxed) {
                        let mut pending_audio: Vec<Fmp4Sample> = Vec::new();
                        if !audio_eof {
                            match primary_audio_reader.next_packet() {
                                Ok(MediaFilePacket::AudioChunk(chunk)) => {
                                    let pcm = aux_mixer.mix_primary(&chunk, primary_audio_gain);
                                    match audio_enc.encode_pcm(&pcm, 1.0) {
                                        Ok(frames) => {
                                            for f in frames {
                                                pending_audio.push(Fmp4Sample {
                                                    data: f.data,
                                                    duration: f.sample_count.max(1),
                                                    is_sync: true,
                                                });
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                                Ok(MediaFilePacket::VideoFrame { .. }) => {}
                                Ok(MediaFilePacket::EndOfStream) => {
                                    audio_eof = true;
                                }
                                Err(err) => {
                                    tx.send_err(err);
                                    break;
                                }
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(10));
                        }

                        let mut pending_video: Vec<Fmp4Sample> = Vec::new();
                        let mut has_keyframe = false;
                        let want_kf =
                            first_video || force_keyframe.swap(false, Ordering::AcqRel);
                        if frame_dirty.swap(false, Ordering::AcqRel) || want_kf {
                            first_video = false;
                            let maybe_img = latest_frame
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .clone();
                            if let Some(img) = maybe_img {
                                match v_enc.encode_rgb(
                                    &img.rgb, img.width, img.height, dur_90k, want_kf,
                                ) {
                                    Ok(Some(chunk)) => {
                                        has_keyframe = chunk.is_keyframe;
                                        pending_video.push(Fmp4Sample {
                                            data: chunk.avcc,
                                            duration: chunk.duration_90k.max(1),
                                            is_sync: chunk.is_keyframe,
                                        });
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        tx.send_err(err);
                                        break;
                                    }
                                }
                            }
                        }

                        let frag_res = match (!pending_video.is_empty(), !pending_audio.is_empty())
                        {
                            (true, true) => {
                                Some(muxer.mux_av_fragment(&pending_video, &pending_audio))
                            }
                            (true, false) => Some(muxer.video_fragment(&pending_video)),
                            (false, true) => Some(muxer.audio_fragment(&pending_audio)),
                            (false, false) => None,
                        };
                        if let Some(res) = frag_res {
                            match res {
                                Ok(frag) => {
                                    seq += 1;
                                    if !tx.send_chunk(
                                        MediaPipelineChunk {
                                            bytes: Arc::new(frag),
                                            is_keyframe: has_keyframe,
                                            seq,
                                            mime,
                                            encoder: enc_label.clone(),
                                        },
                                        &stop,
                                    ) {
                                        break;
                                    }
                                }
                                Err(e) => {
                                    tx.send_err(S2Error::Adapter(e));
                                    break;
                                }
                            }
                        }
                    }

                    stop.store(true, Ordering::SeqCst);
                    if let Some(h) = cap_handle {
                        let _ = h.join();
                    }
                }

                // Case D: Audio-only `FileMedia` -> MP4 (`song.wav as mp4`)
                (None, None) => {
                    while !stop.load(Ordering::Relaxed) {
                        match primary_audio_reader.next_packet() {
                            Ok(MediaFilePacket::AudioChunk(chunk)) => {
                                let pcm = aux_mixer.mix_primary(&chunk, primary_audio_gain);
                                match audio_enc.encode_pcm(&pcm, 1.0) {
                                    Ok(frames) => {
                                        match emit_fmp4_audio_frames(
                                            &mut muxer,
                                            frames,
                                            true,
                                            &mut seq,
                                            mime,
                                            &enc_label,
                                            &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }
                            Ok(MediaFilePacket::VideoFrame { .. }) => {}
                            Ok(MediaFilePacket::EndOfStream) => break,
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }

                    if !stop.load(Ordering::Relaxed)
                        && let Some(mut live_mixer) = aux_mixer.into_live_mixer()
                    {
                        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                            .enable_time()
                            .build()
                        else {
                            return;
                        };
                        rt.block_on(async move {
                            while !stop.load(Ordering::Relaxed) {
                                match tokio::time::timeout(
                                    Duration::from_millis(50),
                                    live_mixer.primary.sub.rx.recv(),
                                )
                                .await
                                {
                                    Ok(Ok(chunk)) => {
                                        let (pcm, eff_gain) = live_mixer.mix_primary_chunk(&chunk);
                                        match audio_enc.encode_pcm(&pcm, eff_gain) {
                                            Ok(frames) => {
                                                if !matches!(
                                                    emit_fmp4_audio_frames(
                                                        &mut muxer,
                                                        frames,
                                                        true,
                                                        &mut seq,
                                                        mime,
                                                        &enc_label,
                                                        &tx,
                                                        &stop,
                                                    ),
                                                    Ok(true)
                                                ) {
                                                    break;
                                                }
                                            }
                                            Err(err) => {
                                                tx.send_err(err);
                                                break;
                                            }
                                        }
                                    }
                                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                    Err(_) => continue,
                                }
                            }
                        });
                        return;
                    }

                    if let Ok(flushed) = audio_enc.flush() {
                        let _ = emit_fmp4_audio_frames(
                            &mut muxer, flushed, true, &mut seq, mime, &enc_label, &tx, &stop,
                        );
                    }
                }

                _ => {}
            }
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn file av mp4 worker: {e}")))?;

    Ok((init_segment, mime, encoder, join))
}

fn start_video_mp4_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    force_keyframe: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    if spec
        .sources
        .iter()
        .any(|s| matches!(s, PipelineSource::FileMedia { .. }))
    {
        return start_file_media_mp4_worker(adapter, audio_hub, spec, tx, force_keyframe, stop);
    }

    let image_src = spec
        .sources
        .iter()
        .find(|s| s.signal_kind() == SignalKind::Image)
        .cloned();
    let audio_sources = extract_audio_sources(spec);

    // 1. Initialize optional video source + H.264 encoder
    let mut video_runtime: Option<VideoSourceRuntime> = None;
    let mut video_enc: Option<Box<dyn VideoEncoderSession>> = None;
    let mut video_cfg: Option<H264TrackConfig> = None;
    let mut primed_video_chunk: Option<EncodedVideoChunk> = None;
    let mut encoder_parts: Vec<String> = Vec::new();

    if let Some(src) = image_src {
        let (rt_src, fps) = match src {
            PipelineSource::ScreenCapture {
                monitor_key,
                width,
                mode,
                interval,
                motion_filter,
            } => {
                let opts = DisplayCaptureOptions {
                    width,
                    mode,
                    compression: DisplayCompression::Auto,
                };
                let raw = adapter.capture_display_screenshot(monitor_key.as_deref(), opts)?;
                let prepped = prepare_image_rgb(&raw, width, mode, true);
                let fps = (1_000_000.0 / (interval.as_micros().max(4_000) as f64))
                    .round()
                    .clamp(1.0, 240.0) as u32;
                (
                    VideoSourceRuntime::Screen {
                        monitor_key,
                        width,
                        mode,
                        interval: interval.max(Duration::from_millis(8)),
                        motion_filter,
                        initial_raw: prepped,
                    },
                    fps,
                )
            }
            PipelineSource::FileImage { path, width, mode } => {
                let norm = normalize_file_path(&path);
                let sig = file_signature(&norm);
                let raw = adapter.decode_image_file(&norm)?;
                let prepped = prepare_image_rgb(&raw, width, mode, true);
                (
                    VideoSourceRuntime::File {
                        path: norm,
                        width,
                        mode,
                        initial_raw: prepped,
                        initial_sig: sig,
                    },
                    1,
                )
            }
            PipelineSource::Audio { .. } | PipelineSource::FileMedia { .. } => unreachable!(),
        };

        let (w, h, first_rgb) = match &rt_src {
            VideoSourceRuntime::Screen { initial_raw, .. }
            | VideoSourceRuntime::File { initial_raw, .. } => {
                (initial_raw.width, initial_raw.height, &initial_raw.rgb)
            }
        };

        let mut enc = adapter.open_h264_encoder_with_options(VideoEncodeOptions {
            width: w,
            height: h,
            fps,
            bitrate_kbps: spec.bitrate_kbps,
            hw: spec.hw,
        })?;
        encoder_parts.push(enc.encoder_name().to_owned());

        let mut cfg = enc.track_config();
        // If encoder generates SPS/PPS lazily on the first IDR frame, prime it right now.
        if cfg.sps.is_empty() || cfg.pps.is_empty() {
            let dur_90k = (90_000u32 / fps.max(1)).max(1);
            if let Some(chunk) = enc.encode_rgb(first_rgb, w, h, dur_90k, true)? {
                primed_video_chunk = Some(chunk);
            }
            cfg = enc.track_config();
        }

        video_cfg = Some(cfg);
        video_enc = Some(enc);
        video_runtime = Some(rt_src);
    }

    // 2. Initialize optional audio mixer + AAC encoder
    let mut audio_mixer: Option<MultiTrackAudioMixer> = None;
    let mut audio_enc: Option<Box<dyn AudioEncoderSession>> = None;
    let mut audio_cfg: Option<AacTrackConfig> = None;

    if !audio_sources.is_empty() {
        let mixer = MultiTrackAudioMixer::open(audio_hub, adapter, &audio_sources)?;
        let enc = adapter.open_aac_encoder(mixer.sample_rate_hz, mixer.target_channels)?;
        encoder_parts.push(enc.encoder_name().to_owned());
        audio_cfg = Some(enc.track_config());
        audio_enc = Some(enc);
        audio_mixer = Some(mixer);
    }

    // 3. Build fMP4 muxer & cache `ftyp + moov` init segment
    let mut muxer = Fmp4Muxer::new(video_cfg, audio_cfg)
        .map_err(|e| S2Error::Adapter(format!("failed to initialize fMP4 muxer: {e}")))?;
    let init_segment = muxer.init_segment();
    let mime = S2OutputFormat::VideoMp4.as_mime();
    let encoder = if encoder_parts.is_empty() {
        "rust/fmp4-muxer".to_owned()
    } else {
        encoder_parts.join("+")
    };
    let enc_label = encoder.clone();
    let worker_adapter = Arc::clone(adapter);

    let join = std::thread::Builder::new()
        .name("s2-pipeline-mp4".to_owned())
        .spawn(move || {
            let mut seq = 0u64;

            // Emit primed initial video fragment immediately if we encoded one during init.
            if let Some(chunk) = primed_video_chunk.take() {
                match emit_fmp4_video_chunk(
                    &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                ) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(e) => {
                        tx.send_err(e);
                        return;
                    }
                }
            }

            match (video_runtime, video_enc, audio_mixer, audio_enc) {
                // Case 1: Video-only ScreenCapture -> MP4
                (Some(VideoSourceRuntime::Screen {
                    monitor_key,
                    width,
                    mode,
                    interval,
                    motion_filter,
                    initial_raw,
                }), Some(mut v_enc), None, None) => {
                    let opts = DisplayCaptureOptions {
                        width,
                        mode,
                        compression: DisplayCompression::Auto,
                    };
                    let mut session: Option<Box<dyn DisplayCaptureSession>> =
                        match worker_adapter.open_display_session(monitor_key.as_deref(), opts) {
                            Some(Ok(s)) => Some(s),
                            _ => None,
                        };
                    let mut tracker = ScreenPhysicsTracker::new();
                    let mut last_img = initial_raw;
                    let dur_90k = ((interval.as_micros() * 90) / 1_000)
                        .clamp(1, u32::MAX as u128) as u32;
                    let mut first_emit = seq == 0;

                    while !stop.load(Ordering::Relaxed) {
                        let want_kf = first_emit || force_keyframe.swap(false, Ordering::AcqRel);
                        let captured = if first_emit {
                            first_emit = false;
                            Ok(Some(last_img.clone()))
                        } else if let Some(sess) = session.as_mut() {
                            match sess.capture_next() {
                                Ok(Some(raw)) => Ok(Some(prepare_image_rgb(&raw, width, mode, true))),
                                Ok(None) => Ok(None),
                                Err(_) => {
                                    session = None;
                                    worker_adapter
                                        .capture_display_screenshot(monitor_key.as_deref(), opts)
                                        .map(|raw| Some(prepare_image_rgb(&raw, width, mode, true)))
                                }
                            }
                        } else {
                            worker_adapter
                                .capture_display_screenshot(monitor_key.as_deref(), opts)
                                .map(|raw| Some(prepare_image_rgb(&raw, width, mode, true)))
                        };

                        let frame_to_encode = match captured {
                            Ok(Some(img)) => {
                                let pass = if motion_filter.is_some() && !want_kf {
                                    let pkt = tracker.process_encoded(
                                        worker_adapter.as_ref(),
                                        &img,
                                        opts,
                                        false,
                                        now_epoch_ms(),
                                        false,
                                    );
                                    matches_motion_filter(&pkt, motion_filter.as_ref())
                                        .unwrap_or(true)
                                } else {
                                    true
                                };
                                last_img = img;
                                if pass || want_kf {
                                    Some(&last_img)
                                } else {
                                    None
                                }
                            }
                            Ok(None) if want_kf => Some(&last_img),
                            Ok(None) => None,
                            Err(err) => {
                                tx.send_err(err);
                                break;
                            }
                        };

                        if let Some(img) = frame_to_encode {
                            match v_enc.encode_rgb(&img.rgb, img.width, img.height, dur_90k, want_kf)
                            {
                                Ok(Some(chunk)) => {
                                    match emit_fmp4_video_chunk(
                                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                                    ) {
                                        Ok(true) => {}
                                        Ok(false) => break,
                                        Err(e) => {
                                            tx.send_err(e);
                                            break;
                                        }
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    tx.send_err(err);
                                    break;
                                }
                            }
                        }

                        let mut slept = Duration::ZERO;
                        while slept < interval && !stop.load(Ordering::Relaxed) {
                            if force_keyframe.load(Ordering::Acquire) {
                                break;
                            }
                            let step = Duration::from_millis(4).min(interval - slept);
                            std::thread::sleep(step);
                            slept += step;
                        }
                    }
                }

                // Case 2: Reactive FileImage (+ optional Audio) -> MP4
                (Some(VideoSourceRuntime::File {
                    path,
                    width,
                    mode,
                    initial_raw,
                    initial_sig,
                }), Some(mut v_enc), mut a_mixer, mut a_enc) => {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        let mut current_img = initial_raw;
                        let mut last_sig = initial_sig;
                        let mut last_video_emit = Instant::now();
                        let mut last_file_poll = Instant::now();

                        // Emit initial IDR frame immediately if not already primed.
                        if seq == 0 {
                            match v_enc.encode_rgb(
                                &current_img.rgb,
                                current_img.width,
                                current_img.height,
                                90_000,
                                true,
                            ) {
                                Ok(Some(chunk)) => {
                                    match emit_fmp4_video_chunk(
                                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                                    ) {
                                        Ok(true) => last_video_emit = Instant::now(),
                                        Ok(false) => return,
                                        Err(e) => {
                                            tx.send_err(e);
                                            return;
                                        }
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    tx.send_err(err);
                                    return;
                                }
                            }
                        }

                        while !stop.load(Ordering::Relaxed) {
                            // 1. Pull next audio chunk if audio track is active (with short timeout)
                            if let (Some(mixer), Some(enc)) = (a_mixer.as_mut(), a_enc.as_mut()) {
                                match tokio::time::timeout(
                                    Duration::from_millis(35),
                                    mixer.primary.sub.rx.recv(),
                                )
                                .await
                                {
                                    Ok(Ok(chunk)) => {
                                        let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                                        match enc.encode_pcm(&pcm, eff_gain) {
                                            Ok(frames) => {
                                                match emit_fmp4_audio_frames(
                                                    &mut muxer, frames, false, &mut seq, mime,
                                                    &enc_label, &tx, &stop,
                                                ) {
                                                    Ok(true) => {}
                                                    Ok(false) => break,
                                                    Err(e) => {
                                                        tx.send_err(e);
                                                        break;
                                                    }
                                                }
                                            }
                                            Err(err) => {
                                                tx.send_err(err);
                                                break;
                                            }
                                        }
                                    }
                                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                    Err(_) => {}
                                }
                            } else {
                                tokio::time::sleep(Duration::from_millis(35)).await;
                            }

                            // 2. Check for on-disk file modifications every 250ms
                            let now = Instant::now();
                            let mut file_changed = false;
                            if now.duration_since(last_file_poll) >= FILE_IMAGE_POLL_INTERVAL {
                                last_file_poll = now;
                                let cur_sig = file_signature(&path);
                                if cur_sig.is_some() && cur_sig != last_sig {
                                    last_sig = cur_sig;
                                    match worker_adapter.decode_image_file(&path) {
                                        Ok(raw) => {
                                            current_img = prepare_image_rgb(&raw, width, mode, true);
                                            file_changed = true;
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                            }

                            // 3. Emit immediate IDR on file change, late-joiner force_keyframe, or 1 Hz VFR heartbeat
                            let kf_requested = force_keyframe.swap(false, Ordering::AcqRel);
                            let heartbeat_due =
                                now.duration_since(last_video_emit) >= STATIC_IMAGE_HEARTBEAT_INTERVAL;

                            if file_changed || kf_requested || heartbeat_due {
                                let elapsed_90k = ((now
                                    .duration_since(last_video_emit)
                                    .as_micros()
                                    * 90)
                                    / 1_000)
                                    .clamp(1_500, 900_000)
                                    as u32;
                                match v_enc.encode_rgb(
                                    &current_img.rgb,
                                    current_img.width,
                                    current_img.height,
                                    elapsed_90k,
                                    true,
                                ) {
                                    Ok(Some(chunk)) => {
                                        match emit_fmp4_video_chunk(
                                            &mut muxer, chunk, &mut seq, mime, &enc_label, &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => last_video_emit = Instant::now(),
                                            Ok(false) => break,
                                            Err(e) => {
                                                tx.send_err(e);
                                                break;
                                            }
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        tx.send_err(err);
                                        break;
                                    }
                                }
                            }
                        }
                    });
                }

                // Case 3: Live ScreenCapture + Live Audio -> MP4
                (Some(VideoSourceRuntime::Screen {
                    monitor_key,
                    width,
                    mode,
                    interval,
                    motion_filter,
                    initial_raw,
                }), Some(mut v_enc), Some(mut mixer), Some(mut a_enc)) => {
                    let latest_frame: Arc<Mutex<Option<RawDisplayImage>>> =
                        Arc::new(Mutex::new(Some(initial_raw.clone())));
                    let frame_dirty = Arc::new(AtomicBool::new(seq == 0));
                    let cap_stop = Arc::clone(&stop);
                    let cap_adapter = Arc::clone(&worker_adapter);
                    let cap_latest = Arc::clone(&latest_frame);
                    let cap_dirty = Arc::clone(&frame_dirty);
                    let opts = DisplayCaptureOptions {
                        width,
                        mode,
                        compression: DisplayCompression::Auto,
                    };

                    // Dedicated non-blocking screen capture feeder thread so display capture never stalls audio.
                    let cap_handle = std::thread::Builder::new()
                        .name("s2-pipeline-av-cap".to_owned())
                        .spawn(move || {
                            let mut session: Option<Box<dyn DisplayCaptureSession>> =
                                match cap_adapter.open_display_session(monitor_key.as_deref(), opts) {
                                    Some(Ok(s)) => Some(s),
                                    _ => None,
                                };
                            let mut tracker = ScreenPhysicsTracker::new();
                            while !cap_stop.load(Ordering::Relaxed) {
                                let raw_res = if let Some(sess) = session.as_mut() {
                                    match sess.capture_next() {
                                        Ok(Some(raw)) => Ok(Some(raw)),
                                        Ok(None) => Ok(None),
                                        Err(_) => {
                                            session = None;
                                            cap_adapter
                                                .capture_display_screenshot(
                                                    monitor_key.as_deref(),
                                                    opts,
                                                )
                                                .map(Some)
                                        }
                                    }
                                } else {
                                    cap_adapter
                                        .capture_display_screenshot(monitor_key.as_deref(), opts)
                                        .map(Some)
                                };

                                if let Ok(Some(raw)) = raw_res {
                                    let prepped = prepare_image_rgb(&raw, width, mode, true);
                                    let pass = if motion_filter.is_some() {
                                        let pkt = tracker.process_encoded(
                                            cap_adapter.as_ref(),
                                            &prepped,
                                            opts,
                                            false,
                                            now_epoch_ms(),
                                            false,
                                        );
                                        matches_motion_filter(&pkt, motion_filter.as_ref())
                                            .unwrap_or(true)
                                    } else {
                                        true
                                    };
                                    if pass {
                                        let mut g = cap_latest
                                            .lock()
                                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                                        *g = Some(prepped);
                                        cap_dirty.store(true, Ordering::Release);
                                    }
                                }

                                let mut slept = Duration::ZERO;
                                while slept < interval && !cap_stop.load(Ordering::Relaxed) {
                                    let step = Duration::from_millis(4).min(interval - slept);
                                    std::thread::sleep(step);
                                    slept += step;
                                }
                            }
                        })
                        .ok();

                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    let dur_90k = ((interval.as_micros() * 90) / 1_000)
                        .clamp(1, u32::MAX as u128) as u32;
                    let loop_stop = Arc::clone(&stop);

                    rt.block_on(async move {
                        let mut first_video = seq == 0;
                        while !loop_stop.load(Ordering::Relaxed) {
                            let mut pending_audio: Vec<Fmp4Sample> = Vec::new();
                            match tokio::time::timeout(
                                Duration::from_millis(20),
                                mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                                    match a_enc.encode_pcm(&pcm, eff_gain) {
                                        Ok(frames) => {
                                            for f in frames {
                                                pending_audio.push(Fmp4Sample {
                                                    data: f.data,
                                                    duration: f.sample_count.max(1),
                                                    is_sync: true,
                                                });
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => {}
                            }

                            let mut pending_video: Vec<Fmp4Sample> = Vec::new();
                            let mut has_keyframe = false;
                            let want_kf =
                                first_video || force_keyframe.swap(false, Ordering::AcqRel);
                            if frame_dirty.swap(false, Ordering::AcqRel) || want_kf {
                                first_video = false;
                                let maybe_img = latest_frame
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .clone();
                                if let Some(img) = maybe_img {
                                    match v_enc.encode_rgb(
                                        &img.rgb, img.width, img.height, dur_90k, want_kf,
                                    ) {
                                        Ok(Some(chunk)) => {
                                            has_keyframe = chunk.is_keyframe;
                                            pending_video.push(Fmp4Sample {
                                                data: chunk.avcc,
                                                duration: chunk.duration_90k.max(1),
                                                is_sync: chunk.is_keyframe,
                                            });
                                        }
                                        Ok(None) => {}
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                            }

                            let frag_res = match (!pending_video.is_empty(), !pending_audio.is_empty())
                            {
                                (true, true) => {
                                    Some(muxer.mux_av_fragment(&pending_video, &pending_audio))
                                }
                                (true, false) => Some(muxer.video_fragment(&pending_video)),
                                (false, true) => Some(muxer.audio_fragment(&pending_audio)),
                                (false, false) => None,
                            };

                            if let Some(res) = frag_res {
                                match res {
                                    Ok(frag) => {
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: Arc::new(frag),
                                                is_keyframe: has_keyframe,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &loop_stop,
                                        ) {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        tx.send_err(S2Error::Adapter(e));
                                        break;
                                    }
                                }
                            }
                        }
                    });

                    stop.store(true, Ordering::SeqCst);
                    if let Some(h) = cap_handle {
                        let _ = h.join();
                    }
                }

                // Case 4: Audio-only -> MP4
                (None, None, Some(mut mixer), Some(mut a_enc)) => {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        while !stop.load(Ordering::Relaxed) {
                            match tokio::time::timeout(
                                Duration::from_millis(50),
                                mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                                    match a_enc.encode_pcm(&pcm, eff_gain) {
                                        Ok(frames) => {
                                            match emit_fmp4_audio_frames(
                                                &mut muxer, frames, true, &mut seq, mime,
                                                &enc_label, &tx, &stop,
                                            ) {
                                                Ok(true) => {}
                                                Ok(false) => break,
                                                Err(e) => {
                                                    tx.send_err(e);
                                                    break;
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => continue,
                            }
                        }
                    });
                }

                _ => {}
            }
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn mp4 pipeline worker: {e}")))?;

    Ok((init_segment, mime, encoder, join))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{S2Engine, WatchSpec};
    use crate::adapter::{FixtureAdapter, HostFacts};
    use crate::fmp4::aac_lc_audio_specific_config;
    use crate::linq_parser::{S2Command, parse_command_str, parse_pipeline_query_str};
    use futures_util::StreamExt;
    use s2_spec::{
        AdapterInfo, AudioDeviceRecord, CapabilityPolicy, DeviceExport, DeviceRecord,
        DisplayMonitorRecord, MemoryPool, MetricSample, MutationReceipt, PolicyPosture, PolicyVerb,
        ProcessRecord, ServiceRecord, ServiceVerb, SocketBinding, StorageVolume, TrustRing,
    };
    use std::sync::atomic::AtomicUsize;

    fn make_ppm_p6(w: u32, h: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for _ in 0..(w * h) {
            out.push(r);
            out.push(g);
            out.push(b);
        }
        out
    }

    fn has_mp4_box(data: &[u8], fourcc: &[u8; 4]) -> bool {
        data.windows(4).any(|w| w == fourcc)
    }

    struct MockVideoEncoder {
        width: u32,
        height: u32,
        encode_calls: Arc<AtomicUsize>,
        forced_keyframes: Arc<AtomicUsize>,
        last_first_byte: Arc<Mutex<Option<u8>>>,
    }

    impl VideoEncoderSession for MockVideoEncoder {
        fn encoder_name(&self) -> &'static str {
            "mock/h264"
        }

        fn track_config(&self) -> H264TrackConfig {
            H264TrackConfig {
                width: self.width,
                height: self.height,
                timescale: 90_000,
                // Minimal valid-shaped SPS & PPS NAL payloads (NAL types 7 and 8)
                sps: vec![0x67, 0x42, 0xC0, 0x1E, 0xD9, 0x00, 0xA0, 0x47, 0xFE, 0x88],
                pps: vec![0x68, 0xCE, 0x38, 0x80],
            }
        }

        fn encode_rgb(
            &mut self,
            rgb: &[u8],
            _width: u32,
            _height: u32,
            duration_90k: u32,
            force_keyframe: bool,
        ) -> Result<Option<EncodedVideoChunk>, S2Error> {
            let n = self.encode_calls.fetch_add(1, Ordering::SeqCst);
            if force_keyframe {
                self.forced_keyframes.fetch_add(1, Ordering::SeqCst);
            }
            let first = rgb.first().copied().unwrap_or(0);
            *self
                .last_first_byte
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(first);
            let is_kf = force_keyframe || n == 0;
            // Length-prefixed AVCC IDR (0x65) or non-IDR (0x41) NAL carrying the first pixel byte as marker
            let nal_type = if is_kf { 0x65 } else { 0x41 };
            let avcc = vec![0, 0, 0, 4, nal_type, first, (n & 0xFF) as u8, 0x88];
            Ok(Some(EncodedVideoChunk {
                avcc,
                is_keyframe: is_kf,
                duration_90k,
            }))
        }
    }

    struct MockAudioEncoder {
        sample_rate: u32,
        channels: u16,
        encode_calls: Arc<AtomicUsize>,
    }

    impl AudioEncoderSession for MockAudioEncoder {
        fn encoder_name(&self) -> &'static str {
            "mock/aac"
        }

        fn track_config(&self) -> AacTrackConfig {
            AacTrackConfig {
                sample_rate: self.sample_rate,
                channels: self.channels,
                audio_specific_config: aac_lc_audio_specific_config(
                    self.sample_rate,
                    self.channels,
                )
                .to_vec(),
            }
        }

        fn encode_pcm(
            &mut self,
            interleaved_f32: &[f32],
            _gain: f32,
        ) -> Result<Vec<EncodedAudioChunk>, S2Error> {
            self.encode_calls.fetch_add(1, Ordering::SeqCst);
            let frames = (interleaved_f32.len() / usize::from(self.channels.max(1))).max(1) as u32;
            Ok(vec![EncodedAudioChunk {
                data: vec![0x21, 0x10, 0x04, 0x60, 0x8C, 0x1C],
                sample_count: frames,
            }])
        }
    }

    struct MockMediaAdapter {
        h264_opens: Arc<AtomicUsize>,
        aac_opens: Arc<AtomicUsize>,
        video_encode_calls: Arc<AtomicUsize>,
        forced_keyframes: Arc<AtomicUsize>,
        last_first_byte: Arc<Mutex<Option<u8>>>,
        last_encode_opts: Arc<Mutex<Option<VideoEncodeOptions>>>,
        audio_encode_calls: Arc<AtomicUsize>,
    }

    impl MockMediaAdapter {
        fn new() -> Self {
            Self {
                h264_opens: Arc::new(AtomicUsize::new(0)),
                aac_opens: Arc::new(AtomicUsize::new(0)),
                video_encode_calls: Arc::new(AtomicUsize::new(0)),
                forced_keyframes: Arc::new(AtomicUsize::new(0)),
                last_first_byte: Arc::new(Mutex::new(None)),
                last_encode_opts: Arc::new(Mutex::new(None)),
                audio_encode_calls: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl PlatformAdapter for MockMediaAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }
        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
        fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }
        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
        fn service_verb(
            &self,
            id: &str,
            verb: ServiceVerb,
            dry_run: bool,
        ) -> Result<MutationReceipt, S2Error> {
            FixtureAdapter.service_verb(id, verb, dry_run)
        }
        fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
            FixtureAdapter.namespace_audio_devices()
        }
        fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
            FixtureAdapter.namespace_display_monitors()
        }
        fn start_audio_capture(
            &self,
            device_key: Option<&str>,
            direction: AudioDirection,
            tx: broadcast::Sender<Arc<RawAudioChunk>>,
            stop: Arc<AtomicBool>,
        ) -> Result<(crate::dsp::AudioCaptureInfo, JoinHandle<()>), S2Error> {
            FixtureAdapter.start_audio_capture(device_key, direction, tx, stop)
        }
        fn capture_display_screenshot(
            &self,
            monitor_key: Option<&str>,
            opts: DisplayCaptureOptions,
        ) -> Result<RawDisplayImage, S2Error> {
            FixtureAdapter.capture_display_screenshot(monitor_key, opts)
        }
        fn media_codecs(&self) -> Vec<String> {
            vec![
                "rust/wav".into(),
                "rust/fmp4-muxer".into(),
                "mock/h264".into(),
                "mock/aac".into(),
            ]
        }
        fn open_h264_encoder(
            &self,
            width: u32,
            height: u32,
            _fps: u32,
        ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
            self.h264_opens.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(MockVideoEncoder {
                width,
                height,
                encode_calls: Arc::clone(&self.video_encode_calls),
                forced_keyframes: Arc::clone(&self.forced_keyframes),
                last_first_byte: Arc::clone(&self.last_first_byte),
            }))
        }
        fn open_h264_encoder_with_options(
            &self,
            opts: VideoEncodeOptions,
        ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
            *self
                .last_encode_opts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(opts);
            self.open_h264_encoder(opts.width, opts.height, opts.fps)
        }
        fn open_aac_encoder(
            &self,
            sample_rate: u32,
            channels: u16,
        ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
            self.aac_opens.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(MockAudioEncoder {
                sample_rate,
                channels,
                encode_calls: Arc::clone(&self.audio_encode_calls),
            }))
        }
    }

    #[test]
    fn slot_compatibility_validator_enforces_all_sink_rules() {
        let audio_src = PipelineSource::Audio {
            device_key: None,
            direction: AudioDirection::Playback,
            gain: 1.0,
            channels: None,
        };
        let mic_src = PipelineSource::Audio {
            device_key: None,
            direction: AudioDirection::Recording,
            gain: 0.8,
            channels: None,
        };
        let img_src = PipelineSource::FileImage {
            path: "./cover.jpg".into(),
            width: Some(1280),
            mode: DisplayColorMode::Rgb,
        };
        let screen_src = PipelineSource::ScreenCapture {
            monitor_key: None,
            width: Some(1280),
            mode: DisplayColorMode::Rgb,
            interval: default_pipeline_video_interval(),
            motion_filter: None,
        };

        // 1. `audio as png` -> rejected with hints
        let err = validate_pipeline_slots(&PipelineSpec {
            sources: vec![audio_src.clone()],
            output: S2OutputFormat::ImagePng,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        })
        .unwrap_err();
        match err {
            S2Error::Parse { message, hint } => {
                assert!(message.contains("image/png"), "msg={message}");
                assert!(message.contains("1 Audio"), "msg={message}");
                assert!(hint.contains("as wav"), "hint={hint}");
            }
            other => panic!("expected Parse error, got {other:?}"),
        }

        // 2. 2 images into `mp4` -> rejected with slot conflict
        let err = validate_pipeline_slots(&PipelineSpec {
            sources: vec![img_src.clone(), screen_src.clone()],
            output: S2OutputFormat::VideoMp4,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        })
        .unwrap_err();
        match err {
            S2Error::Parse { message, .. } => {
                assert!(message.contains("slot conflict"), "msg={message}");
                assert!(message.contains("2 Image"), "msg={message}");
            }
            other => panic!("expected Parse error, got {other:?}"),
        }

        // 3. 2 audios into `wav` and `mp4` -> ACCEPTED for auto-mix!
        assert!(
            validate_pipeline_slots(&PipelineSpec {
                sources: vec![audio_src.clone(), mic_src.clone()],
                output: S2OutputFormat::AudioWav,
                take: None,
                within: None,
                hw: HardwareAccel::Auto,
                bitrate_kbps: None,
            })
            .is_ok()
        );
        assert!(
            validate_pipeline_slots(&PipelineSpec {
                sources: vec![audio_src.clone(), mic_src.clone()],
                output: S2OutputFormat::VideoMp4,
                take: None,
                within: None,
                hw: HardwareAccel::Auto,
                bitrate_kbps: None,
            })
            .is_ok()
        );

        // 4. Image + 2 audios into `mp4` -> ACCEPTED!
        assert!(
            validate_pipeline_slots(&PipelineSpec {
                sources: vec![screen_src.clone(), audio_src.clone(), mic_src.clone()],
                output: S2OutputFormat::VideoMp4,
                take: None,
                within: None,
                hw: HardwareAccel::Auto,
                bitrate_kbps: None,
            })
            .is_ok()
        );

        // 5. Image into `wav` -> REJECTED!
        assert!(
            validate_pipeline_slots(&PipelineSpec {
                sources: vec![screen_src],
                output: S2OutputFormat::AudioWav,
                take: None,
                within: None,
                hw: HardwareAccel::Auto,
                bitrate_kbps: None,
            })
            .is_err()
        );

        // 6. Image + audio into `mjpeg` -> REJECTED with `as mp4` hint!
        let err = validate_pipeline_slots(&PipelineSpec {
            sources: vec![img_src, audio_src],
            output: S2OutputFormat::Wire(WireFormat::MultipartMixedReplace),
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        })
        .unwrap_err();
        match err {
            S2Error::Parse { hint, .. } => assert!(hint.contains("as mp4"), "hint={hint}"),
            other => panic!("expected Parse error, got {other:?}"),
        }
    }

    #[test]
    fn multi_track_pipeline_parser_and_policy_targets() {
        // 1. Reactive file + audio playback with gain -> MP4
        let cmd = parse_command_str("watch '.\\cover.jpg' width=1280 + audio/playback gain=0.7 as mp4")
            .unwrap();
        let spec = match cmd {
            S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(spec.output, S2OutputFormat::VideoMp4);
        assert_eq!(spec.sources.len(), 2);
        assert_eq!(
            spec.sources[0],
            PipelineSource::FileImage {
                path: ".\\cover.jpg".into(),
                width: Some(1280),
                mode: DisplayColorMode::Rgb,
            }
        );
        assert_eq!(
            spec.sources[1],
            PipelineSource::Audio {
                device_key: None,
                direction: AudioDirection::Playback,
                gain: 0.7,
                channels: None,
            }
        );

        // Policy targets MUST include `system.file.read` (locked to TrustRing::Local!)
        let targets = spec.policy_targets();
        assert_eq!(targets, vec!["system.file.read", "system.audio.spectrum"]);
        for posture in [PolicyPosture::TrustedMesh, PolicyPosture::OpenLanRead] {
            let policy = CapabilityPolicy::for_posture(posture);
            // Local caller allowed on every target
            for t in &targets {
                assert!(
                    policy
                        .check(t, PolicyVerb::Stream, TrustRing::Local, false)
                        .is_ok(),
                    "Local should be allowed on {t}"
                );
            }
            // Remote Mesh / Lan callers MUST be denied because of `system.file.read`!
            let mesh_denied = targets
                .iter()
                .any(|t| policy.check(t, PolicyVerb::Stream, TrustRing::Mesh, false).is_err());
            assert!(mesh_denied, "Mesh caller must be denied file-backed pipeline");
            let lan_denied = targets
                .iter()
                .any(|t| policy.check(t, PolicyVerb::Stream, TrustRing::Lan, false).is_err());
            assert!(lan_denied, "Lan caller must be denied file-backed pipeline");
        }

        // 2. `and` track combinator: `watch screen.capture and audio as mp4`
        let cmd = parse_command_str("watch screen.capture and audio as mp4").unwrap();
        let spec = match cmd {
            S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(spec.output, S2OutputFormat::VideoMp4);
        assert_eq!(spec.sources.len(), 2);
        assert!(matches!(spec.sources[0], PipelineSource::ScreenCapture { .. }));
        assert!(matches!(
            spec.sources[1],
            PipelineSource::Audio {
                direction: AudioDirection::Playback,
                ..
            }
        ));

        // 3. `watch audio as wav`
        let cmd = parse_command_str("watch audio as wav").unwrap();
        let spec = match cmd {
            S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(spec.output, S2OutputFormat::AudioWav);
        assert_eq!(spec.sources.len(), 1);

        // 4. `watch audio/mic gain=0.8 as mp3`
        let cmd = parse_command_str("watch audio/mic gain=0.8 as mp3").unwrap();
        let spec = match cmd {
            S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(spec.output, S2OutputFormat::AudioMp3);
        assert_eq!(
            spec.sources[0],
            PipelineSource::Audio {
                device_key: None,
                direction: AudioDirection::Recording,
                gain: 0.8,
                channels: None,
            }
        );
        assert_eq!(spec.policy_targets(), vec!["system.audio.devices.recording"]);

        // 5. 3-track composition: screen + playback + mic -> mp4
        let cmd = parse_command_str(
            "watch screen.capture/mon-1 width=1280 every 30hz + audio/playback gain=0.5 + audio/mic as mp4",
        )
        .unwrap();
        let spec = match cmd {
            S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
            other => panic!("expected Watch, got {other:?}"),
        };
        assert_eq!(spec.sources.len(), 3);
        assert_eq!(
            spec.policy_targets(),
            vec![
                "system.display.capture/mon-1",
                "system.audio.spectrum",
                "system.audio.devices.recording",
            ]
        );

        // 6. `watch audio as png` fails pre-flight slot check!
        assert!(parse_command_str("watch audio as png").is_err());

        // 7. Web helper `parse_pipeline_query_str` handles flat query options
        let web_spec = parse_pipeline_query_str(
            "screen.capture + audio/playback",
            "width=1280 every 30hz gain=0.7 as mp4",
        )
        .unwrap();
        let p = web_spec.pipeline.expect("pipeline");
        assert_eq!(p.output, S2OutputFormat::VideoMp4);
        assert_eq!(p.sources.len(), 2);
        match &p.sources[0] {
            PipelineSource::ScreenCapture { width, interval, .. } => {
                assert_eq!(*width, Some(1280));
                assert_eq!(*interval, Duration::from_micros(33_333));
            }
            other => panic!("expected ScreenCapture, got {other:?}"),
        }
        match &p.sources[1] {
            PipelineSource::Audio { gain, .. } => assert!((*gain - 0.7).abs() < 1e-5),
            other => panic!("expected Audio, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn media_pipeline_hub_shares_single_wav_encoder_and_cleans_up() {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        assert_eq!(engine.active_tap_summary().total, 0);

        let spec = PipelineSpec {
            sources: vec![PipelineSource::Audio {
                device_key: None,
                direction: AudioDirection::Playback,
                gain: 0.8,
                channels: None,
            }],
            output: S2OutputFormat::AudioWav,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        };

        let mut sub1 = engine.subscribe_media_pipeline(spec.clone()).unwrap();
        assert_eq!(sub1.shared_subscriber_count(), 1);
        assert_eq!(sub1.mime, "audio/wav");
        assert_eq!(sub1.encoder, "rust/wav");
        assert_eq!(sub1.init_segment.len(), 44);
        assert_eq!(&sub1.init_segment[0..4], b"RIFF");
        assert_eq!(&sub1.init_segment[8..12], b"WAVE");

        let mut sub2 = engine.subscribe_media_pipeline(spec).unwrap();
        assert_eq!(sub1.shared_subscriber_count(), 2);
        assert_eq!(sub2.shared_subscriber_count(), 2);
        assert_eq!(sub2.init_segment.as_ref(), sub1.init_segment.as_ref());
        assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 1);
        assert_eq!(engine.active_tap_summary().media_pipelines, 1);

        // Both subscribers receive live PCM16LE audio chunks from the single shared worker
        let chunk1 = tokio::time::timeout(Duration::from_secs(2), sub1.rx.recv())
            .await
            .expect("sub1 recv timeout")
            .expect("sub1 broadcast")
            .as_ref()
            .clone()
            .unwrap();
        let chunk2 = tokio::time::timeout(Duration::from_secs(2), sub2.rx.recv())
            .await
            .expect("sub2 recv timeout")
            .expect("sub2 broadcast")
            .as_ref()
            .clone()
            .unwrap();
        assert!(!chunk1.bytes.is_empty());
        assert!(!chunk2.bytes.is_empty());
        assert_eq!(chunk1.mime, "audio/wav");

        drop(sub1);
        assert_eq!(sub2.shared_subscriber_count(), 1);
        drop(sub2);
        assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
    }

    #[tokio::test]
    async fn reactive_file_ppm_plus_audio_mp4_emits_fmp4_reacts_to_disk_edit_and_forces_keyframe() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "s2-pipeline-test-{}",
            now_epoch_ms()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let ppm_path = tmp_dir.join("cover.ppm");
        fs::write(&ppm_path, make_ppm_p6(8, 8, 0x10, 0x20, 0x30)).unwrap();

        let adapter = Arc::new(MockMediaAdapter::new());
        let h264_opens = Arc::clone(&adapter.h264_opens);
        let aac_opens = Arc::clone(&adapter.aac_opens);
        let forced_kfs = Arc::clone(&adapter.forced_keyframes);
        let last_px = Arc::clone(&adapter.last_first_byte);
        let engine = S2Engine::new(adapter);

        let spec = PipelineSpec {
            sources: vec![
                PipelineSource::FileImage {
                    path: ppm_path.to_string_lossy().into_owned(),
                    width: None,
                    mode: DisplayColorMode::Rgb,
                },
                PipelineSource::Audio {
                    device_key: None,
                    direction: AudioDirection::Playback,
                    gain: 1.0,
                    channels: None,
                },
            ],
            output: S2OutputFormat::VideoMp4,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        };

        let mut sub1 = engine.subscribe_media_pipeline(spec.clone()).unwrap();
        assert_eq!(sub1.mime, "video/mp4");
        assert_eq!(sub1.encoder, "mock/h264+mock/aac");
        // Valid fMP4 init segment contains `ftyp` and `moov`
        assert!(has_mp4_box(&sub1.init_segment, b"ftyp"));
        assert!(has_mp4_box(&sub1.init_segment, b"moov"));

        // Collect fragments until we see both a keyframe video fragment and an audio fragment
        let mut saw_video = false;
        let mut saw_audio = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !(saw_video && saw_audio) && tokio::time::Instant::now() < deadline {
            if let Ok(Ok(res)) =
                tokio::time::timeout(Duration::from_millis(500), sub1.rx.recv()).await
            {
                let chunk = res.as_ref().clone().unwrap();
                assert!(has_mp4_box(&chunk.bytes, b"moof"));
                assert!(has_mp4_box(&chunk.bytes, b"mdat"));
                if chunk.is_keyframe {
                    saw_video = true;
                } else {
                    saw_audio = true;
                }
            }
        }
        assert!(saw_video, "expected initial video moof+mdat fragment");
        assert!(saw_audio, "expected live audio moof+mdat fragment");
        assert_eq!(
            *last_px
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Some(0x10)
        );

        // Late-joining Subscriber #2 taps the EXACT SAME encoder instance & triggers `force_keyframe`!
        let kf_before_join = forced_kfs.load(Ordering::SeqCst);
        let mut sub2 = engine.subscribe_media_pipeline(spec).unwrap();
        assert_eq!(sub1.shared_subscriber_count(), 2);
        assert_eq!(sub2.shared_subscriber_count(), 2);
        assert_eq!(h264_opens.load(Ordering::SeqCst), 1);
        assert_eq!(aac_opens.load(Ordering::SeqCst), 1);
        assert_eq!(sub2.init_segment.as_ref(), sub1.init_segment.as_ref());

        // Subscriber #2 must promptly receive a forced IDR keyframe fragment
        let mut sub2_got_kf = false;
        let kf_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !sub2_got_kf && tokio::time::Instant::now() < kf_deadline {
            if let Ok(Ok(res)) =
                tokio::time::timeout(Duration::from_millis(300), sub2.rx.recv()).await
            {
                let chunk = res.as_ref().clone().unwrap();
                if chunk.is_keyframe && has_mp4_box(&chunk.bytes, b"moof") {
                    sub2_got_kf = true;
                }
            }
        }
        assert!(sub2_got_kf, "late joiner must receive forced keyframe");
        assert!(forced_kfs.load(Ordering::SeqCst) > kf_before_join);

        // Modify `cover.ppm` on disk (different dimensions & color -> guaranteed metadata change)
        tokio::time::sleep(Duration::from_millis(50)).await;
        fs::write(&ppm_path, make_ppm_p6(10, 8, 0xEE, 0x11, 0x22)).unwrap();

        let mut saw_updated_pixel = false;
        let edit_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !saw_updated_pixel && tokio::time::Instant::now() < edit_deadline {
            if let Ok(Ok(res)) =
                tokio::time::timeout(Duration::from_millis(300), sub1.rx.recv()).await
            {
                let chunk = res.as_ref().clone().unwrap();
                if chunk.is_keyframe
                    && *last_px
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        == Some(0xEE)
                {
                    saw_updated_pixel = true;
                }
            }
        }
        assert!(
            saw_updated_pixel,
            "modifying cover.ppm on disk must trigger reactive re-decode + fresh IDR fragment"
        );

        drop(sub1);
        drop(sub2);
        assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn reactive_file_image_mjpeg_stream_emits_on_start_and_disk_change() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "s2-file-mjpeg-test-{}",
            now_epoch_ms()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let ppm_path = tmp_dir.join("poster.ppm");
        fs::write(&ppm_path, make_ppm_p6(8, 8, 0x00, 0x00, 0x00)).unwrap();

        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));
        let spec = WatchSpec::for_pipeline(PipelineSpec {
            sources: vec![PipelineSource::FileImage {
                path: ppm_path.to_string_lossy().into_owned(),
                width: None,
                mode: DisplayColorMode::Rgb,
            }],
            output: S2OutputFormat::Wire(WireFormat::MultipartMixedReplace),
            take: Some(2),
            within: Some(Duration::from_secs(3)),
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        });

        let mut stream = engine.subscribe_display_raw(spec);
        let first = stream.next().await.expect("first frame").unwrap();
        assert_eq!(first.frame.width, 8);
        assert_eq!(first.frame.dominant_color, "#000000");

        tokio::time::sleep(Duration::from_millis(50)).await;
        fs::write(&ppm_path, make_ppm_p6(10, 8, 0xFF, 0xFF, 0xFF)).unwrap();

        let second = stream.next().await.expect("updated frame").unwrap();
        assert_eq!(second.frame.width, 10);
        assert_eq!(second.frame.dominant_color, "#ffffff");

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    fn make_pcm16_wav(sample_rate: u32, channels: u16, samples_i16: &[i16]) -> Vec<u8> {
        let mut buf = wav_streaming_header(sample_rate, channels);
        for &s in samples_i16 {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        crate::fmp4::patch_wav_header_sizes(&mut buf);
        buf
    }

    fn make_extensible_float32_wav(sample_rate: u32, channels: u16, samples_f32: &[f32]) -> Vec<u8> {
        let block_align = channels * 4;
        let byte_rate = sample_rate * u32::from(block_align);
        let data_len = (samples_f32.len() * 4) as u32;
        let riff_size = 4 + (8 + 40) + (8 + data_len);

        let mut buf = Vec::with_capacity((riff_size + 8) as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");

        // WAVE_FORMAT_EXTENSIBLE fmt chunk (40 bytes)
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&0xFFFEu16.to_le_bytes()); // format_tag
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&32u16.to_le_bytes()); // bits_per_sample
        buf.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        buf.extend_from_slice(&32u16.to_le_bytes()); // validBitsPerSample
        buf.extend_from_slice(&0x3u32.to_le_bytes()); // channel mask
        buf.extend_from_slice(&KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);

        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples_f32 {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        buf
    }

    #[test]
    fn pure_rust_wav_reader_round_trip_finite_loop_and_extensible() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "s2-wav-reader-test-{}",
            now_epoch_ms()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();

        // 1. 48 kHz stereo PCM16 WAV (2400 frames = 50ms -> 3 chunks of ~20ms: 960, 960, 480)
        let wav_path = tmp_dir.join("tone.wav");
        let total_frames = 2_400usize;
        let mut pcm16 = Vec::with_capacity(total_frames * 2);
        for i in 0..total_frames {
            let l: i16 = if i % 2 == 0 { 16_384 } else { -16_384 };
            let r: i16 = 8_192;
            pcm16.push(l);
            pcm16.push(r);
        }
        fs::write(&wav_path, make_pcm16_wav(48_000, 2, &pcm16)).unwrap();

        let path_str = wav_path.to_string_lossy().into_owned();
        let probe = probe_wav_file(&path_str).unwrap();
        assert!(!probe.has_video);
        assert!(probe.has_audio);
        assert_eq!(probe.sample_rate_hz, Some(48_000));
        assert_eq!(probe.channels, Some(2));
        assert_eq!(probe.backend, "rust/wav-reader");

        // Finite read -> verify exact float values and clean EndOfStream
        let mut reader = open_wav_media_reader(MediaFileOpenOptions {
            path: path_str.clone(),
            want_video: false,
            want_audio: true,
            target_width: None,
            color_mode: DisplayColorMode::Rgb,
            loop_media: false,
        })
        .unwrap();

        let mut collected = Vec::new();
        let mut chunk_count = 0usize;
        loop {
            match reader.next_packet().unwrap() {
                MediaFilePacket::AudioChunk(c) => {
                    assert_eq!(c.sample_rate_hz, 48_000);
                    assert_eq!(c.native_channels, 2);
                    collected.extend(c.samples);
                    chunk_count += 1;
                }
                MediaFilePacket::EndOfStream => break,
                MediaFilePacket::VideoFrame { .. } => panic!("WAV should not emit VideoFrame"),
            }
        }
        assert_eq!(chunk_count, 3);
        assert_eq!(collected.len(), total_frames * 2);
        assert!((collected[0] - 0.5).abs() < 1e-4, "left[0]={}", collected[0]);
        assert!((collected[1] - 0.25).abs() < 1e-4, "right[0]={}", collected[1]);
        assert!((collected[2] + 0.5).abs() < 1e-4, "left[1]={}", collected[2]);

        // Looping read -> wraps cleanly past total_frames without returning EndOfStream
        let mut loop_reader = open_wav_media_reader(MediaFileOpenOptions {
            path: path_str,
            want_video: false,
            want_audio: true,
            target_width: None,
            color_mode: DisplayColorMode::Rgb,
            loop_media: true,
        })
        .unwrap();
        let mut loop_samples = 0usize;
        let mut wrapped_first_sample = None;
        for idx in 0..4 {
            match loop_reader.next_packet().unwrap() {
                MediaFilePacket::AudioChunk(c) => {
                    if idx == 3 {
                        wrapped_first_sample = Some(c.samples[0]);
                    }
                    loop_samples += c.samples.len();
                }
                other => panic!("expected AudioChunk on loop iteration {idx}, got {other:?}"),
            }
        }
        assert!(loop_samples > total_frames * 2);
        assert!((wrapped_first_sample.unwrap() - 0.5).abs() < 1e-4);

        // 2. WAVE_FORMAT_EXTENSIBLE IEEE Float32 WAV
        let ext_path = tmp_dir.join("float_ext.wav");
        fs::write(
            &ext_path,
            make_extensible_float32_wav(44_100, 2, &[0.75, -0.25, 0.5, -0.5]),
        )
        .unwrap();
        let ext_str = ext_path.to_string_lossy().into_owned();
        let ext_probe = probe_wav_file(&ext_str).unwrap();
        assert_eq!(ext_probe.sample_rate_hz, Some(44_100));
        assert_eq!(ext_probe.channels, Some(2));
        let mut ext_reader = open_wav_media_reader(MediaFileOpenOptions {
            path: ext_str,
            want_video: false,
            want_audio: true,
            target_width: None,
            color_mode: DisplayColorMode::Rgb,
            loop_media: false,
        })
        .unwrap();
        match ext_reader.next_packet().unwrap() {
            MediaFilePacket::AudioChunk(c) => {
                assert_eq!(c.samples, vec![0.75, -0.25, 0.5, -0.5]);
            }
            other => panic!("expected AudioChunk, got {other:?}"),
        }
        assert!(matches!(
            ext_reader.next_packet().unwrap(),
            MediaFilePacket::EndOfStream
        ));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn bundled_file_media_parser_slot_checker_hw_bitrate_and_policy() {
        let parse_pipe = |cmd: &str| -> PipelineSpec {
            match parse_command_str(cmd).unwrap_or_else(|e| panic!("failed `{cmd}`: {e}")) {
                S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
                other => panic!("expected Watch for `{cmd}`, got {other:?}"),
            }
        };

        // 1. `watch '.\clip.mkv' as mp4` (auto-binds {visual, audio})
        let s1 = parse_pipe("watch '.\\clip.mkv' as mp4");
        assert_eq!(s1.output, S2OutputFormat::VideoMp4);
        assert_eq!(s1.sources.len(), 1);
        assert_eq!(s1.sources[0].signal_set(), SignalSet::AV);
        assert_eq!(s1.policy_targets(), vec!["system.file.read"]);

        // 2. `watch '.\clip.mkv' as mp3` & `as wav` (auto-projects audio)
        let s2_mp3 = parse_pipe("watch '.\\clip.mkv' as mp3");
        assert_eq!(s2_mp3.output, S2OutputFormat::AudioMp3);
        assert_eq!(s2_mp3.sources[0].signal_set(), SignalSet::AV);
        let s2_wav = parse_pipe("watch '.\\clip.mkv' as wav");
        assert_eq!(s2_wav.output, S2OutputFormat::AudioWav);

        // 3. `watch '.\clip.mkv' as mjpeg` (auto-projects video)
        let s3 = parse_pipe("watch '.\\clip.mkv' as mjpeg");
        assert_eq!(
            s3.output,
            S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
        );
        assert_eq!(s3.sources[0].signal_set(), SignalSet::AV);

        // 4. `watch '.\clip.mkv' + audio/mic gain=0.8 as mp4` (voiceover mix)
        let s4 = parse_pipe("watch '.\\clip.mkv' + audio/mic gain=0.8 as mp4");
        assert_eq!(s4.sources.len(), 2);
        assert_eq!(s4.sources[0].signal_set(), SignalSet::AV);
        assert_eq!(s4.sources[1].signal_set(), SignalSet::AUDIO);
        assert_eq!(
            s4.policy_targets(),
            vec!["system.file.read", "system.audio.devices.recording"]
        );

        // 5. `watch '.\clip.mkv' audio=off + audio/playback as mp4` (audio replace)
        let s5 = parse_pipe("watch '.\\clip.mkv' audio=off + audio/playback as mp4");
        assert_eq!(s5.sources.len(), 2);
        match &s5.sources[0] {
            PipelineSource::FileMedia {
                video_enabled,
                audio_enabled,
                ..
            } => {
                assert!(*video_enabled);
                assert!(!*audio_enabled);
            }
            other => panic!("expected FileMedia, got {other:?}"),
        }
        assert_eq!(s5.sources[0].signal_set(), SignalSet::IMAGE);
        assert_eq!(s5.sources[1].signal_set(), SignalSet::AUDIO);

        // 6. `watch '.\cover.jpg' + '.\song.wav' as mp4` (image + audio file)
        let s6 = parse_pipe("watch '.\\cover.jpg' + '.\\song.wav' as mp4");
        assert_eq!(s6.sources.len(), 2);
        assert!(matches!(s6.sources[0], PipelineSource::FileImage { .. }));
        match &s6.sources[1] {
            PipelineSource::FileMedia {
                video_enabled,
                audio_enabled,
                signals,
                ..
            } => {
                assert!(!*video_enabled);
                assert!(*audio_enabled);
                assert_eq!(*signals, SignalSet::AUDIO);
            }
            other => panic!("expected FileMedia audio, got {other:?}"),
        }
        assert_eq!(s6.policy_targets(), vec!["system.file.read"]);

        // 7. `watch screen.capture width=1280 hw=on bitrate=4M + audio/playback as mp4`
        let s7 = parse_pipe(
            "watch screen.capture width=1280 hw=on bitrate=4M + audio/playback as mp4",
        );
        assert_eq!(s7.hw, HardwareAccel::On);
        assert_eq!(s7.bitrate_kbps, Some(4_000));
        assert_eq!(s7.sources.len(), 2);

        // Bitrate suffixes & flexible clause placement (`every` / `take` / `within` after `+ audio` or `as mp4`)
        let s7b = parse_pipe(
            "watch screen.capture + audio/playback every 60hz as mp4 hw=off bitrate=2.5M take 5 within 10s",
        );
        assert_eq!(s7b.hw, HardwareAccel::Off);
        assert_eq!(s7b.bitrate_kbps, Some(2_500));
        assert_eq!(s7b.take, Some(5));
        assert_eq!(s7b.within, Some(Duration::from_secs(10)));
        match &s7b.sources[0] {
            PipelineSource::ScreenCapture { interval, .. } => {
                assert_eq!(*interval, Duration::from_micros(16_667));
            }
            other => panic!("expected ScreenCapture, got {other:?}"),
        }

        let s7c = parse_pipe("watch '.\\song.wav' loop=true gain=0.6 channels=mono as wav");
        match &s7c.sources[0] {
            PipelineSource::FileMedia {
                loop_media,
                gain,
                channels,
                ..
            } => {
                assert!(*loop_media);
                assert!((*gain - 0.6).abs() < 1e-5);
                assert_eq!(*channels, Some(AudioChannelLayout::Mono));
            }
            other => panic!("expected FileMedia, got {other:?}"),
        }

        // 8. Policy check: `FileMedia` always includes `system.file.read` (Local-only!)
        let policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMesh);
        for target in s1.policy_targets() {
            assert!(
                policy
                    .check(&target, PolicyVerb::Stream, TrustRing::Local, false)
                    .is_ok()
            );
            assert!(
                policy
                    .check(&target, PolicyVerb::Stream, TrustRing::Mesh, false)
                    .is_err()
            );
        }

        // 9. Reject invalid combinations cleanly
        assert!(parse_command_str("watch screen.capture as mp3").is_err());
        assert!(parse_command_str("watch '.\\clip.mkv' + '.\\other.mkv' as mp4").is_err());
        assert!(parse_command_str("watch '.\\song.wav' as mjpeg").is_err());
        assert!(parse_command_str("watch '.\\clip.mkv' video=off audio=off as mp4").is_err());
        assert!(parse_command_str("watch '.\\clip.mkv' + audio/mic as mjpeg").is_err());
    }

    #[tokio::test]
    async fn media_pipeline_hub_file_wav_to_wav_and_ppm_plus_wav_to_mp4_finish_cleanly() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "s2-file-media-hub-test-{}",
            now_epoch_ms()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();

        let wav_path = tmp_dir.join("song.wav");
        let ppm_path = tmp_dir.join("cover.ppm");
        // 48 kHz stereo, 1920 frames (40ms -> 2 chunks)
        let samples: Vec<i16> = (0..(1_920 * 2))
            .map(|i| if i % 2 == 0 { 12_000 } else { -12_000 })
            .collect();
        fs::write(&wav_path, make_pcm16_wav(48_000, 2, &samples)).unwrap();
        fs::write(&ppm_path, make_ppm_p6(8, 8, 0x44, 0x55, 0x66)).unwrap();

        let wav_str = wav_path.to_string_lossy().into_owned();
        let ppm_str = ppm_path.to_string_lossy().into_owned();

        // Part 1: `watch '<temp.wav>' as wav`
        {
            let engine = S2Engine::new(Arc::new(FixtureAdapter));
            let cmd = parse_command_str(&format!("watch '{wav_str}' as wav")).unwrap();
            let spec = match cmd {
                S2Command::Watch(w) => w.pipeline.expect("wav pipeline"),
                other => panic!("expected Watch, got {other:?}"),
            };
            assert!(spec.is_finite());

            let mut sub = engine.subscribe_media_pipeline(spec).unwrap();
            assert_eq!(sub.mime, "audio/wav");
            assert_eq!(sub.encoder, "rust/wav");
            assert_eq!(&sub.init_segment[0..4], b"RIFF");
            assert_eq!(&sub.init_segment[8..12], b"WAVE");

            let mut total_pcm_bytes = 0usize;
            let mut got_closed = false;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                match tokio::time::timeout(Duration::from_millis(500), sub.rx.recv()).await {
                    Ok(Ok(res)) => {
                        let chunk = res.as_ref().clone().unwrap();
                        total_pcm_bytes += chunk.bytes.len();
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => {
                        got_closed = true;
                        break;
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Err(_) => break,
                }
            }
            assert!(got_closed, "finite wav pipeline must terminate cleanly on EOS");
            assert_eq!(total_pcm_bytes, samples.len() * 2);

            drop(sub);
            assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
        }

        // Part 2: `watch '<temp.ppm>' + '<temp.wav>' as mp4` with `hw=on bitrate=4M`
        {
            let adapter = Arc::new(MockMediaAdapter::new());
            let last_opts = Arc::clone(&adapter.last_encode_opts);
            let engine = S2Engine::new(adapter);

            let cmd = parse_command_str(&format!(
                "watch '{ppm_str}' + '{wav_str}' hw=on bitrate=4M as mp4"
            ))
            .unwrap();
            let spec = match cmd {
                S2Command::Watch(w) => w.pipeline.expect("mp4 pipeline"),
                other => panic!("expected Watch, got {other:?}"),
            };
            assert!(spec.is_finite());
            assert_eq!(spec.hw, HardwareAccel::On);
            assert_eq!(spec.bitrate_kbps, Some(4_000));

            let mut sub = engine.subscribe_media_pipeline(spec).unwrap();
            assert_eq!(sub.mime, "video/mp4");
            assert_eq!(sub.encoder, "mock/h264+mock/aac");
            assert!(has_mp4_box(&sub.init_segment, b"ftyp"));
            assert!(has_mp4_box(&sub.init_segment, b"moov"));

            let opts = last_opts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .expect("VideoEncodeOptions must be passed to open_h264_encoder_with_options");
            assert_eq!(opts.hw, HardwareAccel::On);
            assert_eq!(opts.bitrate_kbps, Some(4_000));
            assert_eq!(opts.width, 8);
            assert_eq!(opts.height, 8);

            let mut saw_video = false;
            let mut saw_audio = false;
            let mut got_closed = false;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                match tokio::time::timeout(Duration::from_millis(500), sub.rx.recv()).await {
                    Ok(Ok(res)) => {
                        let chunk = res.as_ref().clone().unwrap();
                        assert!(has_mp4_box(&chunk.bytes, b"moof"));
                        assert!(has_mp4_box(&chunk.bytes, b"mdat"));
                        if chunk.is_keyframe {
                            saw_video = true;
                        } else {
                            saw_audio = true;
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => {
                        got_closed = true;
                        break;
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Err(_) => break,
                }
            }
            assert!(saw_video, "expected video moof+mdat fragment");
            assert!(saw_audio, "expected audio moof+mdat fragment");
            assert!(got_closed, "finite ppm+wav mp4 pipeline must terminate cleanly on EOS");

            drop(sub);
            assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
        }

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
