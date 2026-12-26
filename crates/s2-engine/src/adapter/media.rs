use super::*;

/// Options passed when opening an OS/hardware H.264 video encoder session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VideoEncodeOptions {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: Option<u32>,
    pub hw: HardwareAccel,
}

/// Probed media container / file stream metadata returned by [`PlatformAdapter::probe_media_file`].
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

/// Options passed when opening a local audio/video file reader via [`PlatformAdapter::open_media_file`].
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
    VideoFrame {
        image: RawDisplayImage,
        pts_ms: u64,
    },
    AudioChunk(RawAudioChunk),
    EndOfStream,
}

/// Stateful streaming demuxer/decoder session for local media files (`.wav`, `.mp4`, `.mkv`, `.mp3`, ...).
pub trait MediaFileReaderSession: Send {
    fn probe(&self) -> &MediaFileProbe;
    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error>;
}
