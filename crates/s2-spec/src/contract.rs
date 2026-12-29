//! Shared result and encoding types for platform and media providers.
use crate::PolicyDenial;
pub use linqr_codec::WireFormat;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Serialize, Deserialize)]
pub enum S2Error {
    #[error("parse error: {message} (hint: {hint})")]
    Parse { message: String, hint: String },

    #[error("query error on `{domain}`: {message} (hint: {hint})")]
    Query {
        domain: String,
        message: String,
        hint: String,
    },

    #[error(
        "unknown domain `{requested}` — available domains: this, card, lan, doctor, capabilities, memory, storage, devices, services, processes, sockets, metrics (try `s2 describe`)"
    )]
    UnknownDomain { requested: String },

    #[error("entity `{id}` not found in domain `{domain}`")]
    NotFound { domain: String, id: String },

    #[error("capability `{namespace}` is unavailable on `{host}`: {reason}")]
    CapabilityUnavailable {
        namespace: String,
        host: String,
        reason: String,
        #[serde(skip_serializing_if = "Vec::is_empty", default)]
        siblings: Vec<String>,
    },

    #[error("policy denied `{}` on `{}`: {} (hint: {})", .0.verb, .0.namespace, .0.message, .0.hint)]
    PolicyDenied(Box<PolicyDenial>),

    #[error("{message}")]
    Peer {
        kind: crate::FleetFailureKind,
        message: String,
    },

    #[error("audio interrupted: {0}")]
    AudioInterrupted(String),

    #[error("adapter error: {0}")]
    Adapter(String),
}

/// Encompasses structured [`WireFormat`] encodings (JSON, NDJSON, CBOR,
/// CBOR-Seq, Protobuf v3, Proto3 schema, SSE, Multipart MJPEG/PNG), direct
/// image MIME payloads (`image/png`, `image/jpeg`), and live media streams
/// (`audio/wav`, `audio/aac`, `audio/mpeg`, `video/mp4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum S2OutputFormat {
    TextPlain,
    TextAnsi,
    ImagePng,
    ImageJpeg,
    AudioWav,
    AudioAac,
    AudioMp3,
    VideoMp4,
    Wire(WireFormat),
}

impl S2OutputFormat {
    /// Parses a short alias or canonical MIME type for `as <format>`.
    pub fn parse(raw: &str) -> Result<Self, S2Error> {
        let base = raw
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match base.as_str() {
            "text/plain" | "text" | "plain" | "txt" => Ok(Self::TextPlain),
            "text/x-ansi" | "ansi" => Ok(Self::TextAnsi),
            "png" | "image/png" => Ok(Self::ImagePng),
            "jpeg" | "jpg" | "image/jpeg" => Ok(Self::ImageJpeg),
            "wav" | "wave" | "audio/wav" | "audio/x-wav" => Ok(Self::AudioWav),
            "aac" | "audio/aac" | "audio/mp4" => Ok(Self::AudioAac),
            "mp3" | "audio/mpeg" | "audio/mp3" => Ok(Self::AudioMp3),
            "mp4" | "video/mp4" | "h264" | "fmp4" => Ok(Self::VideoMp4),
            _ => WireFormat::parse(&base).map(Self::Wire).ok_or_else(|| S2Error::Parse {
                message: format!("unsupported output format `{raw}`"),
                hint: "Supported `as` formats: json, ndjson, cbor, cbor-seq, protobuf (pb), proto, sse, multipart (mjpeg, multipart/x-mixed-replace), text/plain, text/x-ansi, png (image/png), jpeg (image/jpeg), wav (audio/wav), aac (audio/aac), mp3 (audio/mpeg), mp4 (video/mp4, h264, fmp4)."
                    .into(),
            }),
        }
    }

    /// Returns the canonical HTTP `Content-Type` MIME string for this format.
    pub const fn as_mime(self) -> &'static str {
        match self {
            Self::TextPlain => "text/plain; charset=utf-8",
            Self::TextAnsi => "text/x-ansi; charset=utf-8",
            Self::ImagePng => "image/png",
            Self::ImageJpeg => "image/jpeg",
            Self::AudioWav => "audio/wav",
            Self::AudioAac => "audio/aac",
            Self::AudioMp3 => "audio/mpeg",
            Self::VideoMp4 => "video/mp4",
            Self::Wire(w) => w.as_mime(),
        }
    }

    /// Extracts the underlying [`WireFormat`] if this is a structured wire format.
    pub const fn as_wire_format(self) -> Option<WireFormat> {
        match self {
            Self::Wire(w) => Some(w),
            Self::TextPlain
            | Self::TextAnsi
            | Self::ImagePng
            | Self::ImageJpeg
            | Self::AudioWav
            | Self::AudioAac
            | Self::AudioMp3
            | Self::VideoMp4 => None,
        }
    }

    /// Returns `true` when the caller explicitly requested lossy JPEG (`as image/jpeg` / `as jpeg`).
    pub const fn prefers_jpeg(self) -> bool {
        matches!(self, Self::ImageJpeg)
    }

    /// Returns `true` when this output format is a continuous audio or video media container/stream.
    pub const fn is_media_stream(self) -> bool {
        matches!(
            self,
            Self::AudioWav | Self::AudioAac | Self::AudioMp3 | Self::VideoMp4
        )
    }
}
