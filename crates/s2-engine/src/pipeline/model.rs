//! Serializable command model shared by the parser and optional media runtime.
use crate::adapter::{HardwareAccel, S2Error};
use crate::codec::{S2OutputFormat, WireFormat};
use linqr_wire::WireQuery;
use s2_spec::{AudioChannelLayout, AudioDirection, DisplayColorMode};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::time::Duration;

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
