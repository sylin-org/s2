use crate::{
    AudioCaptureInfo, AudioEncoderSession, DisplayCaptureSession, EncodedDisplayImage,
    RawAudioChunk, RawDisplayImage, VideoEncoderSession,
};
pub use s2_spec::S2Error;
use s2_spec::{AudioDirection, DisplayCaptureOptions, DisplayColorMode};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, atomic::AtomicBool};
use std::thread::JoinHandle;
use std::{fs::File, io::Read, path::Path};
use tokio::sync::broadcast;

/// Hardware video encoder acceleration preference (`hw=auto|on|off`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareAccel {
    #[default]
    Auto,
    On,
    Off,
}

impl HardwareAccel {
    pub fn parse_str(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "on" | "true" | "hw" | "gpu" | "1" => Ok(Self::On),
            "off" | "false" | "sw" | "cpu" | "0" => Ok(Self::Off),
            other => Err(format!("unsupported hardware acceleration value `{other}`")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

impl std::fmt::Display for HardwareAccel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Options passed when opening an OS/hardware H.264 video encoder session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VideoEncodeOptions {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: Option<u32>,
    pub hw: HardwareAccel,
}

/// Probed media container / file stream metadata returned by [`MediaAdapter::probe_media_file`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaFileProbe {
    pub has_video: bool,
    pub has_audio: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fps: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sample_rate_hz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub channels: Option<u16>,
    pub backend: String,
}

/// Options passed when opening a local audio/video file reader via [`MediaAdapter::open_media_file`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFileOpenOptions {
    pub path: String,
    pub want_video: bool,
    pub want_audio: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub target_width: Option<u32>,
    #[serde(default)]
    pub color_mode: DisplayColorMode,
    #[serde(default)]
    pub loop_media: bool,
}

/// Decoded video frame or audio PCM chunk yielded by [`MediaFileReaderSession::next_packet`].
#[derive(Clone, Debug)]
pub enum MediaFilePacket {
    VideoFrame { image: RawDisplayImage, pts_ms: u64 },
    AudioChunk(RawAudioChunk),
    EndOfStream,
}

/// Stateful streaming demuxer/decoder session for local media files (`.wav`, `.mp4`, `.mkv`, `.mp3`, ...).
pub trait MediaFileReaderSession: Send {
    fn probe(&self) -> &MediaFileProbe;
    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error>;
}

const MAX_DECODED_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

pub(crate) fn image_label_from_path(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_owned()
}

pub(crate) fn file_starts_with_ppm_p6(path: &str) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic).is_ok() && magic == *b"P6"
}

pub fn try_decode_png_in_process(path: &str) -> Option<Result<RawDisplayImage, String>> {
    let mut file = File::open(path).ok()?;
    let mut magic = [0u8; 8];
    if file.read_exact(&mut magic).is_err() || magic != PNG_MAGIC {
        return None;
    }

    let max_rest = MAX_DECODED_IMAGE_BYTES.saturating_sub(magic.len());
    let mut bytes = Vec::new();
    if let Ok(meta) = file.metadata() {
        let hint = (meta.len() as usize).min(MAX_DECODED_IMAGE_BYTES);
        bytes.reserve(hint);
    }
    bytes.extend_from_slice(&magic);

    let mut limited = file.take((max_rest as u64).saturating_add(1));
    if let Err(err) = limited.read_to_end(&mut bytes) {
        return Some(Err(format!("failed to read PNG file `{path}`: {err}")));
    }
    if bytes.len() > MAX_DECODED_IMAGE_BYTES {
        return Some(Err(format!(
            "PNG file `{path}` exceeds {MAX_DECODED_IMAGE_BYTES}-byte in-process read limit"
        )));
    }

    Some(
        crate::display::decode_png_rgb24(&bytes).map(|(width, height, rgb)| RawDisplayImage {
            monitor_id: image_label_from_path(path),
            width,
            height,
            native_width: width,
            native_height: height,
            rgb,
        }),
    )
}

/// Native capture and codec hooks. Unavailable providers report their platform identity.
pub trait MediaAdapter: Send + Sync + 'static {
    fn media_host(&self) -> String;

    /// Starts a demand-activated OS audio PCM capture thread feeding `tx` until `stop` becomes `true`.
    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        _tx: broadcast::Sender<Arc<RawAudioChunk>>,
        _stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        let namespace = match (device_key, direction) {
            (Some(id), AudioDirection::Playback) => {
                format!("system.audio.playback/{id}.spectrum")
            }
            (Some(id), AudioDirection::Recording) => {
                format!("system.audio.recording/{id}.spectrum")
            }
            (None, AudioDirection::Recording) => "system.audio.recording".into(),
            (None, AudioDirection::Playback) => "system.audio.playback.spectrum".into(),
        };
        Err(S2Error::CapabilityUnavailable {
            namespace,
            host: self.media_host(),
            reason: "real-time audio spectrum capture is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Optional persistent display capture session hook for high-FPS streaming
    /// (e.g. Windows DXGI Desktop Duplication kept alive across frames).
    ///
    /// Returning `None` tells [`crate::display::DisplayCaptureHub`] to fall back cleanly
    /// to [`MediaAdapter::capture_display_screenshot`].
    fn open_display_session(
        &self,
        _monitor_key: Option<&str>,
        _opts: DisplayCaptureOptions,
    ) -> Option<Result<Box<dyn DisplayCaptureSession>, S2Error>> {
        None
    }

    /// Captures an RGB24 frame of the primary display or a specific monitor (`monitor_key`).
    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        _opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        let namespace = match monitor_key {
            Some(id) => format!("system.display/{id}.capture"),
            None => "system.display.capture".into(),
        };
        Err(S2Error::CapabilityUnavailable {
            namespace,
            host: self.media_host(),
            reason: "display capture is not supported by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Advertises display image encoders available on this host adapter (ordered by preference).
    fn display_encoders(&self) -> Vec<String> {
        vec!["rust/deflate-png".into(), "rust/raw-png".into()]
    }

    /// Optional OS-native display image encoder hook (e.g. Windows WIC PNG/JPEG or Linux encoder).
    ///
    /// Returns `None` to fall back cleanly to S²'s pure-Rust fast deflate PNG (`rust/deflate-png`).
    fn encode_display_image(
        &self,
        _img: &RawDisplayImage,
        _opts: DisplayCaptureOptions,
        _prefer_jpeg: bool,
    ) -> Option<EncodedDisplayImage> {
        None
    }

    /// Advertises audio/video media codecs and muxers available on this host adapter.
    fn media_codecs(&self) -> Vec<String> {
        vec!["rust/wav".into(), "rust/fmp4-muxer".into()]
    }

    /// Decodes a local image file on disk into tightly packed RGB24 [`RawDisplayImage`].
    ///
    /// Portable P6 and non-interlaced 8-bit PNG decoding.
    fn decode_image_file(&self, path: &str) -> Result<RawDisplayImage, S2Error> {
        let normalized = crate::pipeline::normalize_file_path(path);
        if let Some(result) = try_decode_png_in_process(&normalized) {
            return result.map_err(S2Error::Adapter);
        }
        if normalized.to_ascii_lowercase().ends_with(".ppm") || file_starts_with_ppm_p6(&normalized)
        {
            return crate::pipeline::decode_ppm_p6_file(&normalized);
        }
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: self.media_host(),
            reason: format!(
                "native image file decoding for `{normalized}` is not available on this host adapter (portable fallback supports `.ppm` P6 and PNG. Other formats require a platform decoder)"
            ),
            siblings: vec!["system.display.capture".into()],
        })
    }

    /// Opens an OS/hardware H.264 video encoder session (`video/mp4` fMP4 streams).
    fn open_h264_encoder(
        &self,
        _width: u32,
        _height: u32,
        _fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.h264".into(),
            host: self.media_host(),
            reason: "H.264 video encoder is not available on this host adapter; try sibling formats `multipart/x-mixed-replace` (`as mjpeg`), `image/png` (`as png`), or `image/jpeg` (`as jpeg`)".into(),
            siblings: vec![
                "multipart/x-mixed-replace".into(),
                "image/png".into(),
                "image/jpeg".into(),
            ],
        })
    }

    /// Opens an OS/hardware H.264 video encoder session with explicit bitrate and hardware acceleration options.
    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        self.open_h264_encoder(opts.width, opts.height, opts.fps)
    }

    /// Probes a local media file on disk to discover its video/audio streams and parameters.
    ///
    /// The portable default handles `.wav` files in-process; platform adapters override this
    /// with OS-native demuxers (Windows Media Foundation / Linux `ffmpeg` or `ffprobe`).
    fn probe_media_file(&self, path: &str) -> Result<MediaFileProbe, S2Error> {
        let normalized = crate::pipeline::normalize_file_path(path);
        if crate::pipeline::is_wav_file_candidate(&normalized) {
            return crate::pipeline::probe_wav_file(&normalized);
        }
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: self.media_host(),
            reason: format!(
                "OS media file demuxer for `{normalized}` is not available on this host adapter (portable fallback supports `.wav`; Windows Media Foundation or Linux ffmpeg is required for MP4/MKV/MP3/FLAC/WebM)"
            ),
            siblings: vec![
                "system.display.capture".into(),
                "system.audio.playback.spectrum".into(),
            ],
        })
    }

    /// Opens a streaming local media file reader yielding decoded video frames and/or PCM audio chunks.
    ///
    /// The portable default handles `.wav` files in-process; platform adapters override this
    /// with OS-native demuxers/decoders (Windows Media Foundation / Linux `ffmpeg`).
    fn open_media_file(
        &self,
        opts: MediaFileOpenOptions,
    ) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
        let normalized = crate::pipeline::normalize_file_path(&opts.path);
        if crate::pipeline::is_wav_file_candidate(&normalized) {
            return crate::pipeline::open_wav_media_reader(MediaFileOpenOptions {
                path: normalized,
                ..opts
            });
        }
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: self.media_host(),
            reason: format!(
                "OS media file demuxer for `{normalized}` is not available on this host adapter (portable fallback supports `.wav`; Windows Media Foundation or Linux ffmpeg is required for MP4/MKV/MP3/FLAC/WebM)"
            ),
            siblings: vec![
                "system.display.capture".into(),
                "system.audio.playback.spectrum".into(),
            ],
        })
    }

    /// Opens an OS/hardware AAC-LC audio encoder session (`audio/aac` and `video/mp4` audio tracks).
    fn open_aac_encoder(
        &self,
        _sample_rate: u32,
        _channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.aac".into(),
            host: self.media_host(),
            reason: "AAC audio encoder is not available on this host adapter; try sibling format `audio/wav` (`as wav`)".into(),
            siblings: vec!["audio/wav".into()],
        })
    }

    /// Opens an MP3 audio encoder session (`audio/mpeg`).
    fn open_mp3_encoder(
        &self,
        _sample_rate: u32,
        _channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.mp3".into(),
            host: self.media_host(),
            reason: "MP3 audio encoder is not available on this host adapter; try `as wav`, `as aac`, or install `ffmpeg` on PATH".into(),
            siblings: vec!["audio/wav".into(), "audio/aac".into()],
        })
    }
}
