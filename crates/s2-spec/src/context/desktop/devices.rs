use linqr::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
// ============================================================================
// Typed Collection Records: Audio & Clipboard MIME
// ============================================================================

#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum AudioDirection {
    Playback,
    Recording,
}

impl AudioDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Playback => "playback",
            Self::Recording => "recording",
        }
    }
}

fn default_audio_channels() -> u8 {
    2
}

fn default_audio_layout() -> String {
    "stereo".to_owned()
}

fn default_audio_sample_rate_hz() -> u32 {
    48_000
}

/// Typed audio endpoint record backing `system.audio.inventory[.playback|.recording]`.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioDeviceRecord {
    pub id: String,
    pub native_id: String,
    pub name: String,
    pub direction: AudioDirection,
    pub is_default: bool,
    pub connected: bool,
    pub volume: f64,
    pub muted: bool,
    #[serde(default = "default_audio_channels")]
    pub channels: u8,
    #[serde(default = "default_audio_layout")]
    pub layout: String,
    #[serde(default = "default_audio_sample_rate_hz")]
    pub sample_rate_hz: u32,
}

const GENERIC_CHANNEL_LABELS: [&str; 32] = [
    "ch0", "ch1", "ch2", "ch3", "ch4", "ch5", "ch6", "ch7", "ch8", "ch9", "ch10", "ch11", "ch12",
    "ch13", "ch14", "ch15", "ch16", "ch17", "ch18", "ch19", "ch20", "ch21", "ch22", "ch23", "ch24",
    "ch25", "ch26", "ch27", "ch28", "ch29", "ch30", "ch31",
];

/// Requested channel mixing layout for `system.audio.playback.spectrum` streams.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioChannelLayout {
    #[default]
    #[serde(rename = "mono")]
    Mono,
    #[serde(rename = "stereo")]
    Stereo,
    #[serde(rename = "quad")]
    Quad,
    #[serde(rename = "5.1")]
    Surround51,
    #[serde(rename = "7.1")]
    Surround71,
    #[serde(rename = "native")]
    Native,
}

impl AudioChannelLayout {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mono => "mono",
            Self::Stereo => "stereo",
            Self::Quad => "quad",
            Self::Surround51 => "5.1",
            Self::Surround71 => "7.1",
            Self::Native => "native",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mono" | "1.0" => Ok(Self::Mono),
            "stereo" | "2.0" => Ok(Self::Stereo),
            "quad" | "4.0" => Ok(Self::Quad),
            "5.1" | "surround51" | "5_1" => Ok(Self::Surround51),
            "7.1" | "surround71" | "7_1" => Ok(Self::Surround71),
            "native" => Ok(Self::Native),
            other => Err(format!(
                "invalid audio channel layout `{other}` (expected: mono | stereo | quad | 5.1 | 7.1 | native)"
            )),
        }
    }

    pub fn channel_count(self) -> Option<usize> {
        match self {
            Self::Mono => Some(1),
            Self::Stereo => Some(2),
            Self::Quad => Some(4),
            Self::Surround51 => Some(6),
            Self::Surround71 => Some(8),
            Self::Native => None,
        }
    }

    pub fn labels_for_count(n: usize) -> Vec<&'static str> {
        match n {
            0 => Vec::new(),
            1 => vec!["mono"],
            2 => vec!["left", "right"],
            4 => vec!["fl", "fr", "rl", "rr"],
            6 => vec!["fl", "fr", "fc", "lfe", "rl", "rr"],
            8 => vec!["fl", "fr", "fc", "lfe", "rl", "rr", "sl", "sr"],
            other => (0..other)
                .map(|i| GENERIC_CHANNEL_LABELS.get(i).copied().unwrap_or("ch"))
                .collect(),
        }
    }

    pub fn from_channel_count(n: u8) -> Self {
        match n {
            1 => Self::Mono,
            2 => Self::Stereo,
            4 => Self::Quad,
            6 => Self::Surround51,
            8 => Self::Surround71,
            _ => Self::Native,
        }
    }
}

impl fmt::Display for AudioChannelLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Per-subscriber FFT spectrum configuration (`layout` + quantized perceptual `bins`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpectrumOptions {
    #[serde(default)]
    pub layout: AudioChannelLayout,
    #[serde(default = "default_spectrum_bins")]
    pub bins: u8,
}

fn default_spectrum_bins() -> u8 {
    24
}

impl Default for SpectrumOptions {
    fn default() -> Self {
        Self {
            layout: AudioChannelLayout::Mono,
            bins: 24,
        }
    }
}

impl SpectrumOptions {
    /// Validates a requested FFT bin count (`3 | 8 | 16 | 24 | 32`).
    pub fn validate_bins(n: u8) -> Result<u8, String> {
        match n {
            3 | 8 | 16 | 24 | 32 => Ok(n),
            other => Err(format!(
                "unsupported spectrum bin count `{other}` (supported: 3, 8, 16, 24, 32)"
            )),
        }
    }
}

/// `LinqR`-queryable scalar projection of [`AudioSpectrumFrame`] used for `where` filtering.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSpectrumScalar {
    #[linqr(key)]
    pub device_id: String,
    pub ts_ms: u64,
    pub layout: String,
    pub bins: u8,
    pub rms: f64,
    pub peak: f64,
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    pub centroid_hz: u32,
    pub beat: bool,
}

/// Real-time FFT spectrum frame emitted on `system.audio.playback.spectrum` reactive streams.
///
/// Scalar fields are filterable via `LinqR` (`AudioSpectrumFrame::schema()` / `to_scalar()`),
/// while `bands` and per-channel `channels` are always present in JSON and selectable via `select`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSpectrumFrame {
    pub device_id: String,
    pub ts_ms: u64,
    pub layout: String,
    pub bins: u8,
    pub bands: Vec<f64>,
    #[serde(default)]
    pub channels: BTreeMap<String, Vec<f64>>,
    pub rms: f64,
    pub peak: f64,
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    pub centroid_hz: u32,
    pub beat: bool,
}

impl AudioSpectrumFrame {
    /// Returns the `LinqR` entity schema for scalar spectrum predicates.
    pub fn schema() -> &'static linqr::entity::Schema {
        AudioSpectrumScalar::schema()
    }

    /// Projects this frame into its `LinqR`-queryable scalar row.
    pub fn to_scalar(&self) -> AudioSpectrumScalar {
        AudioSpectrumScalar {
            device_id: self.device_id.clone(),
            ts_ms: self.ts_ms,
            layout: self.layout.clone(),
            bins: self.bins,
            rms: self.rms,
            peak: self.peak,
            bass: self.bass,
            mid: self.mid,
            treble: self.treble,
            centroid_hz: self.centroid_hz,
            beat: self.beat,
        }
    }
}

/// Single available clipboard format entry backing `system.clipboard.formats`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardMimeEntry {
    #[linqr(key)]
    pub mime: String,
    pub kind: String,
    pub bytes: u64,
}

// ============================================================================
// Typed Display Models (`system.display.*`)
// ============================================================================

/// Output PNG color mode for `system.display.capture` and `system.display.preview`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayColorMode {
    #[default]
    Rgb,
    Gray,
}

impl DisplayColorMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Rgb => "rgb",
            Self::Gray => "gray",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rgb" | "color" => Ok(Self::Rgb),
            "gray" | "grey" | "grayscale" => Ok(Self::Gray),
            other => Err(format!(
                "invalid display color mode `{other}` (expected: rgb | gray)"
            )),
        }
    }
}

impl fmt::Display for DisplayColorMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Output compression strategy for `system.display.capture` and `system.display.preview`.
///
/// `Auto` defaults to lossless (OS lossless PNG -> pure-Rust fast deflate PNG), unless
/// `Lossy` or `as image/jpeg` is explicitly requested.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayCompression {
    #[default]
    Auto,
    Lossless,
    Lossy,
    None,
}

impl DisplayCompression {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Lossless => "lossless",
            Self::Lossy => "lossy",
            Self::None => "none",
        }
    }

    pub fn parse_str(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "lossless" | "png" => Ok(Self::Lossless),
            "lossy" | "jpeg" | "jpg" => Ok(Self::Lossy),
            "none" | "raw" => Ok(Self::None),
            other => Err(format!(
                "invalid display compression `{other}` (expected: auto | lossless | lossy | none)"
            )),
        }
    }
}

impl fmt::Display for DisplayCompression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Connected display monitor record backing `system.display.inventory`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Queryable)]
pub struct DisplayMonitorRecord {
    #[linqr(key)]
    pub id: String,
    pub native_id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub refresh_hz: u32,
    pub scale: f64,
    pub primary: bool,
}

/// Capture options (`width` + `mode` + `compression`) for `system.display.capture` / `preview`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayCaptureOptions {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub mode: DisplayColorMode,
    #[serde(default)]
    pub compression: DisplayCompression,
}

impl DisplayCaptureOptions {
    /// Compact 320px RGB thumbnail preset backing `system.display.preview`.
    pub fn preview() -> Self {
        Self {
            width: Some(320),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Auto,
        }
    }

    /// Default 256px RGB stream preset backing `watch screen.capture` / `watch display.capture`.
    pub fn stream_default() -> Self {
        Self {
            width: Some(256),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Auto,
        }
    }

    /// Validates a requested output width (`32..=3840`).
    pub fn validate_width(w: u32) -> Result<u32, String> {
        if (32..=3840).contains(&w) {
            Ok(w)
        } else {
            Err(format!(
                "display capture width `{w}` out of range (supported: 32..=3840)"
            ))
        }
    }
}

/// `LinqR`-queryable scalar projection of [`DisplayPreviewFrame`] used for `where` filtering.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Queryable)]
pub struct DisplayPreviewScalar {
    #[linqr(key)]
    pub monitor_id: String,
    pub ts_ms: u64,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub mode: String,
    pub mime: String,
    #[serde(default)]
    pub encoder: String,
    pub bytes: u64,
    pub motion: f64,
    pub changed_pct: f64,
    pub luma: f64,
    pub dominant_color: String,
}

/// Streamed display preview frame with screen physics (motion, luma, dominant color) and encoded image payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayPreviewFrame {
    pub monitor_id: String,
    pub ts_ms: u64,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub mode: String,
    pub mime: String,
    #[serde(default)]
    pub encoder: String,
    pub bytes: u64,
    pub motion: f64,
    pub changed_pct: f64,
    pub luma: f64,
    pub dominant_color: String,
    pub data_b64: String,
}

impl DisplayPreviewFrame {
    /// Returns the `LinqR` entity schema for scalar display preview predicates.
    pub fn schema() -> &'static linqr::entity::Schema {
        DisplayPreviewScalar::schema()
    }

    /// Projects this frame into its `LinqR`-queryable scalar row.
    pub fn to_scalar(&self) -> DisplayPreviewScalar {
        DisplayPreviewScalar {
            monitor_id: self.monitor_id.clone(),
            ts_ms: self.ts_ms,
            width: self.width,
            height: self.height,
            native_width: self.native_width,
            native_height: self.native_height,
            mode: self.mode.clone(),
            mime: self.mime.clone(),
            encoder: self.encoder.clone(),
            bytes: self.bytes,
            motion: self.motion,
            changed_pct: self.changed_pct,
            luma: self.luma,
            dominant_color: self.dominant_color.clone(),
        }
    }
}

/// One active worker. Subscriber fan-out does not duplicate a pipeline.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaPipelineRecord {
    #[linqr(key)]
    pub id: String,
    pub sink_format: String,
    pub node_count: u64,
    pub dropped_frames: u64,
    pub duck_gain_db: Option<f64>,
    pub subscriber_count: u64,
}
