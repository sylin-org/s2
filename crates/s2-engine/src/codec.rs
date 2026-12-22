//! S²'s hyper-terse, load-once hot LinqR query codec bootloader.
//!
//! Registers every S² `#[derive(Queryable)]` entity and declarative host clause
//! **once** per process inside a shared [`HotCodecCache`] (`256` prepared entries),
//! powering Shell-Native LINQ parsing, typo-aware diagnostics, self-describing
//! dialect export (`CodecDescriptor`), and zero-`protoc` binary wire encoding
//! (JSON, NDJSON, CBOR, CBOR-Seq, Protobuf v3, SSE).

use crate::adapter::S2Error;
use linqr_codec::{Codec, CodecError};
use s2_spec::{
    AudioDeviceRecord, AudioSpectrumFrame, ClipboardMimeEntry, ConsoleVtRecord, DeviceExport,
    DeviceRecord, DisplayMonitorRecord, DisplayPreviewScalar, MachineCard, MemoryPool,
    MetricSample, NamespaceCapabilityRow, PackageRecord, ProcessRecord, ServiceDependency,
    ServiceRecord, SocketBinding, StorageVolume, SystemEventRecord,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

pub use linqr_codec::{CodecDescriptor, DecodedQuery, HotCodecCache, HotCodecStats, WireFormat};

/// Bounded hot prepared-query cache capacity for S².
pub const S2_CODEC_CACHE_CAPACITY: usize = 256;

static S2_CODEC: OnceLock<Arc<HotCodecCache>> = OnceLock::new();

/// Returns S²'s process-wide, load-once hot [`HotCodecCache`].
///
/// Built declaratively on first access and shared lock-free across CLI, HTTP,
/// SSE, and MCP threads for the lifetime of the process.
pub fn s2_codec() -> &'static Arc<HotCodecCache> {
    S2_CODEC.get_or_init(|| {
        let codec = Codec::builder()
            // ---- Queryable S² Core Domains & Sub-Collections ----
            .entity::<ProcessRecord>("processes")
            .entity::<ServiceRecord>("services")
            .entity_with_aliases::<ServiceDependency>("dependencies", &["deps"])
            .entity::<DeviceRecord>("devices")
            .entity::<DeviceExport>("exports")
            .entity_with_aliases::<MemoryPool>("memory", &["pools"])
            .entity::<StorageVolume>("storage")
            .entity::<SocketBinding>("sockets")
            .entity::<MetricSample>("metrics")
            .entity::<MachineCard>("lan")
            .entity::<NamespaceCapabilityRow>("capabilities")
            // ---- Tier-0 Capability Collections & Reactive Streams ----
            .entity_with_aliases::<AudioDeviceRecord>(
                "system.audio.devices",
                &[
                    "audio.devices",
                    "system.audio.devices.playback",
                    "system.audio.devices.recording",
                ],
            )
            .entity_with_aliases::<ClipboardMimeEntry>(
                "system.clipboard.mime",
                &["clipboard.mime"],
            )
            .entity_with_aliases::<DisplayMonitorRecord>(
                "system.display.monitors",
                &[
                    "display.monitors",
                    "display.monitor",
                    "screen.monitors",
                    "screen.monitor",
                ],
            )
            .entity_with_aliases::<ConsoleVtRecord>(
                "system.console.vts",
                &["console.vts", "tty.vts"],
            )
            .entity_with_aliases::<PackageRecord>(
                "system.packages",
                &[
                    "packages",
                    "package",
                    "pkg",
                    "system.packages.updates",
                    "packages.updates",
                    "pkg.updates",
                ],
            )
            .schema_with_aliases(
                "audio.spectrum",
                &["system.audio.spectrum"],
                AudioSpectrumFrame::schema(),
            )
            .entity_with_aliases::<DisplayPreviewScalar>(
                "display.capture",
                &[
                    "system.display.capture",
                    "screen.capture",
                    "display.preview",
                    "system.display.preview",
                    "screen.preview",
                ],
            )
            .entity_with_aliases::<SystemEventRecord>("system.events", &["events", "event"])
            // ---- Declarative S² Host Clauses ----
            .flag("details", &["--details"])
            .clause_doc("details", "Show full column set and extended diagnostic fields.")
            .flag(
                "changes_only",
                &[
                    "--changes-only",
                    "changes-only",
                    "--no-initial",
                    "no-initial",
                    "no_initial",
                ],
            )
            .clause_doc(
                "changes_only",
                "Skip initial snapshot emission on watch streams; emit deltas only.",
            )
            .flag("dry_run", &["--dry-run", "dry-run", "--plan", "plan"])
            .clause_doc("dry_run", "Preview a mutation or action without applying OS changes.")
            .keyword("as", &["--as", "format"])
            .clause_doc(
                "as",
                "Select wire or media output format (json, ndjson, cbor, cbor-seq, protobuf, proto, sse, multipart, text/plain, text/x-ansi, image/png, image/jpeg, wav, aac, mp3, mp4).",
            )
            .clause_value_hint("as", "format|mime")
            .keyword("every", &["--every", "interval"])
            .clause_doc("every", "Sampling or polling cadence for watch streams (e.g. 500ms, .5s, 2s).")
            .clause_value_hint("every", "duration")
            .keyword("within", &["--within", "timeout", "for"])
            .clause_doc("within", "Maximum wall-clock duration for a watch stream (e.g. 5s, 1m).")
            .clause_value_hint("within", "duration")
            .kv("width", &["--width"])
            .clause_doc("width", "Target pixel width for display capture downscaling (32..=3840).")
            .clause_value_hint("width", "32..=3840")
            .kv("mode", &["--mode"])
            .clause_doc("mode", "Display capture color mode.")
            .clause_values("mode", &["rgb", "gray"])
            .kv("compression", &["--compression"])
            .clause_doc(
                "compression",
                "Display image compression tier (auto defaults to lossless PNG unless JPEG is requested).",
            )
            .clause_values("compression", &["auto", "lossless", "lossy", "none"])
            .kv("bins", &["--bins"])
            .clause_doc("bins", "Log-spaced perceptual FFT bin count for audio.spectrum.")
            .clause_values("bins", &["3", "8", "16", "24", "32"])
            .kv("channels", &["--channels"])
            .clause_doc("channels", "Audio channel mixing layout alias.")
            .clause_values("channels", &["mono", "stereo", "quad", "5.1", "7.1", "native"])
            .kv("layout", &["--layout"])
            .clause_doc("layout", "Audio channel mixing layout for audio.spectrum.")
            .clause_values("layout", &["mono", "stereo", "quad", "5.1", "7.1", "native"])
            .kv("gain", &["--gain"])
            .clause_doc("gain", "Audio track linear gain multiplier (e.g. 0.0..=4.0, default 1.0).")
            .clause_value_hint("gain", "0.0..=4.0")
            .kv("hw", &["--hw"])
            .clause_doc("hw", "Hardware video encoder acceleration preference (auto, on, off).")
            .clause_values("hw", &["auto", "on", "off"])
            .kv("bitrate", &["--bitrate"])
            .clause_doc("bitrate", "Target video encoder bitrate in kbps or Mbps (e.g. 4000, 2500k, 4M).")
            .clause_value_hint("bitrate", "kbps|2M")
            .kv("audio", &["--audio"])
            .clause_doc("audio", "Enable or disable audio track on bundled file media sources.")
            .clause_values("audio", &["on", "off"])
            .kv("video", &["--video"])
            .clause_doc("video", "Enable or disable video track on bundled file media sources.")
            .clause_values("video", &["on", "off"])
            .kv("loop", &["--loop"])
            .clause_doc("loop", "Loop finite file media sources continuously.")
            .clause_values("loop", &["true", "false"])
            .nested_query("having", &[])
            .clause_doc(
                "having",
                "Filter parent entities by a nested sub-collection query (pools, exports, dependencies).",
            )
            .build()
            .expect("S² static codec definition must never collide or fail boot validation");

        Arc::new(HotCodecCache::new(codec, S2_CODEC_CACHE_CAPACITY))
    })
}

/// Unified output format negotiated via S²'s `as <format>` clause.
///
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

/// Converts a span- and typo-rich [`CodecError`] into a clean [`S2Error::Parse`].
pub fn codec_err_to_s2(err: CodecError) -> S2Error {
    match err {
        CodecError::UnknownEntity {
            entity,
            suggestion,
            valid_entities,
            span,
        } => {
            let mut hint = String::new();
            if let Some(s) = suggestion {
                hint.push_str(&format!("Did you mean `{s}`? "));
            }
            if !valid_entities.is_empty() {
                hint.push_str(&format!("Valid entities: {}.", valid_entities.join(", ")));
            }
            S2Error::Parse {
                message: format!("unknown entity `{entity}` at bytes {}..{}", span.start, span.end),
                hint: hint.trim().to_owned(),
            }
        }
        CodecError::UnknownField {
            entity,
            field,
            suggestion,
            valid_fields,
            span,
        } => {
            let mut hint = String::new();
            if let Some(s) = suggestion {
                hint.push_str(&format!("Did you mean `{s}`? "));
            }
            if !valid_fields.is_empty() {
                hint.push_str(&format!(
                    "Valid fields for `{entity}`: {}",
                    valid_fields.join(", ")
                ));
            }
            S2Error::Parse {
                message: format!(
                    "unknown field `{field}` on `{entity}` (bytes {}..{})",
                    span.start, span.end
                ),
                hint: hint.trim().to_owned(),
            }
        }
        CodecError::UnknownToken {
            token,
            suggestion,
            span,
            hint,
        } => {
            let mut hint_parts = Vec::new();
            if let Some(s) = suggestion {
                hint_parts.push(format!("Did you mean `{s}`?"));
            }
            if let Some(h) = hint {
                hint_parts.push(h);
            }
            if hint_parts.is_empty() {
                hint_parts.push(
                    "Supported clauses: where, orderby, select, distinct, skip, take, count, exists, as, every, within, details."
                        .into(),
                );
            }
            S2Error::Parse {
                message: format!(
                    "unexpected token `{token}` at bytes {}..{}",
                    span.start, span.end
                ),
                hint: hint_parts.join(" "),
            }
        }
        CodecError::Syntax {
            message,
            span,
            hint,
        } => S2Error::Parse {
            message: format!("{message} (bytes {}..{})", span.start, span.end),
            hint: hint.unwrap_or_else(|| "Check query syntax with `s2 help` or `s2 describe`.".into()),
        },
        CodecError::InvalidClauseValue {
            clause,
            value,
            allowed,
            span,
            hint,
        } => {
            let mut h = format!("Valid values for `{clause}`: {}", allowed.join(" | "));
            if let Some(extra) = hint {
                h.push_str(&format!(" ({extra})"));
            }
            S2Error::Parse {
                message: format!(
                    "invalid value `{value}` for `{clause}` (bytes {}..{})",
                    span.start, span.end
                ),
                hint: h,
            }
        }
        CodecError::DuplicateClause { clause, span } => S2Error::Parse {
            message: format!(
                "duplicate clause `{clause}` at bytes {}..{}",
                span.start, span.end
            ),
            hint: format!("Specify `{clause}` only once per query."),
        },
        CodecError::InvalidLiteral {
            field,
            expected,
            raw,
            span,
        } => {
            let hint = if let Some(inner) = expected
                .strip_prefix("one of [")
                .and_then(|s| s.strip_suffix(']'))
            {
                let piped = inner
                    .split(',')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" | ");
                format!("valid values for `{field}`: {piped}")
            } else {
                format!("Expected {expected} for `{field}`.")
            };
            S2Error::Parse {
                message: format!(
                    "invalid value `{raw}` for field `{field}` (bytes {}..{})",
                    span.start, span.end
                ),
                hint,
            }
        }
        CodecError::Complexity { message } => S2Error::Parse {
            message,
            hint: "Simplify filter nesting or reduce `in` list size.".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s2_codec_boots_with_all_entities_clauses_and_hot_cache() {
        let cache = s2_codec();
        let desc = cache.codec().describe();

        for entity in [
            "processes",
            "services",
            "dependencies",
            "devices",
            "exports",
            "memory",
            "storage",
            "sockets",
            "metrics",
            "lan",
            "capabilities",
            "system.audio.devices",
            "system.clipboard.mime",
            "system.display.monitors",
            "audio.spectrum",
            "display.capture",
            "system.events",
        ] {
            assert!(
                cache.codec().schema(entity).is_some(),
                "expected registered entity `{entity}`"
            );
        }

        // Verify key aliases resolve cleanly
        assert_eq!(cache.codec().resolve_entity("audio.devices"), Some("system.audio.devices"));
        assert_eq!(cache.codec().resolve_entity("clipboard.mime"), Some("system.clipboard.mime"));
        assert_eq!(cache.codec().resolve_entity("display.monitors"), Some("system.display.monitors"));
        assert_eq!(cache.codec().resolve_entity("screen.monitors"), Some("system.display.monitors"));
        assert_eq!(cache.codec().resolve_entity("screen.capture"), Some("display.capture"));
        assert_eq!(cache.codec().resolve_entity("display.preview"), Some("display.capture"));
        assert_eq!(cache.codec().resolve_entity("screen.preview"), Some("display.capture"));
        assert_eq!(cache.codec().resolve_entity("pools"), Some("memory"));
        assert_eq!(cache.codec().resolve_entity("deps"), Some("dependencies"));
        assert_eq!(cache.codec().resolve_entity("events"), Some("system.events"));
        assert_eq!(cache.codec().resolve_entity("event"), Some("system.events"));

        // Verify declared host clauses
        assert!(desc.clauses.len() >= 13);
        let comp = desc
            .clauses
            .iter()
            .find(|c| c.name == "compression")
            .expect("compression clause");
        assert_eq!(comp.allowed_values, vec!["auto", "lossless", "lossy", "none"]);

        // Hot cache decodes & hits on second call
        let first = cache
            .decode_hot("processes", "where name = s2.exe take 5 as protobuf", 0)
            .unwrap();
        let second = cache
            .decode_hot("processes", "where name = s2.exe take 5 as protobuf", 0)
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(first.clauses.value("as"), Some("protobuf"));
        assert_eq!(first.query.take, Some(5));
        assert!(cache.stats().hits >= 1);

        // Proto3 schema generation works for registered entities
        let proto = cache
            .codec()
            .proto_schema("processes", Some("s2.v1"))
            .expect("proto3 schema");
        assert!(proto.contains("syntax = \"proto3\";"));
        assert!(proto.contains("package s2.v1;"));
        assert!(proto.contains("message ProcessRecord"));
    }

    #[test]
    fn s2_output_format_parses_wire_and_image_formats() {
        assert_eq!(
            S2OutputFormat::parse("json").unwrap(),
            S2OutputFormat::Wire(WireFormat::Json)
        );
        assert_eq!(
            S2OutputFormat::parse("ndjson").unwrap(),
            S2OutputFormat::Wire(WireFormat::Ndjson)
        );
        assert_eq!(
            S2OutputFormat::parse("cbor").unwrap(),
            S2OutputFormat::Wire(WireFormat::Cbor)
        );
        assert_eq!(
            S2OutputFormat::parse("cbor-seq").unwrap(),
            S2OutputFormat::Wire(WireFormat::CborSeq)
        );
        assert_eq!(
            S2OutputFormat::parse("protobuf").unwrap(),
            S2OutputFormat::Wire(WireFormat::Protobuf)
        );
        assert_eq!(
            S2OutputFormat::parse("pb").unwrap(),
            S2OutputFormat::Wire(WireFormat::Protobuf)
        );
        assert_eq!(
            S2OutputFormat::parse("proto").unwrap(),
            S2OutputFormat::Wire(WireFormat::ProtoSchema)
        );
        assert_eq!(
            S2OutputFormat::parse("proto-schema").unwrap(),
            S2OutputFormat::Wire(WireFormat::ProtoSchema)
        );
        assert_eq!(
            S2OutputFormat::parse("sse").unwrap(),
            S2OutputFormat::Wire(WireFormat::Sse)
        );
        assert_eq!(
            S2OutputFormat::parse("multipart/x-mixed-replace").unwrap(),
            S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
        );
        assert_eq!(
            S2OutputFormat::parse("mjpeg").unwrap(),
            S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
        );
        assert_eq!(
            S2OutputFormat::parse("png").unwrap(),
            S2OutputFormat::ImagePng
        );
        assert_eq!(
            S2OutputFormat::parse("image/png").unwrap(),
            S2OutputFormat::ImagePng
        );
        assert_eq!(
            S2OutputFormat::parse("jpeg").unwrap(),
            S2OutputFormat::ImageJpeg
        );
        assert_eq!(
            S2OutputFormat::parse("jpg").unwrap(),
            S2OutputFormat::ImageJpeg
        );
        assert_eq!(
            S2OutputFormat::parse("image/jpeg").unwrap(),
            S2OutputFormat::ImageJpeg
        );
        assert_eq!(S2OutputFormat::ImagePng.as_mime(), "image/png");
        assert_eq!(S2OutputFormat::ImageJpeg.as_mime(), "image/jpeg");
        assert_eq!(S2OutputFormat::parse("wav").unwrap(), S2OutputFormat::AudioWav);
        assert_eq!(S2OutputFormat::parse("wave").unwrap(), S2OutputFormat::AudioWav);
        assert_eq!(S2OutputFormat::parse("audio/wav").unwrap(), S2OutputFormat::AudioWav);
        assert_eq!(S2OutputFormat::parse("audio/x-wav").unwrap(), S2OutputFormat::AudioWav);
        assert_eq!(S2OutputFormat::AudioWav.as_mime(), "audio/wav");
        assert_eq!(S2OutputFormat::parse("aac").unwrap(), S2OutputFormat::AudioAac);
        assert_eq!(S2OutputFormat::parse("audio/aac").unwrap(), S2OutputFormat::AudioAac);
        assert_eq!(S2OutputFormat::parse("audio/mp4").unwrap(), S2OutputFormat::AudioAac);
        assert_eq!(S2OutputFormat::AudioAac.as_mime(), "audio/aac");
        assert_eq!(S2OutputFormat::parse("mp3").unwrap(), S2OutputFormat::AudioMp3);
        assert_eq!(S2OutputFormat::parse("audio/mpeg").unwrap(), S2OutputFormat::AudioMp3);
        assert_eq!(S2OutputFormat::parse("audio/mp3").unwrap(), S2OutputFormat::AudioMp3);
        assert_eq!(S2OutputFormat::AudioMp3.as_mime(), "audio/mpeg");
        assert_eq!(S2OutputFormat::parse("mp4").unwrap(), S2OutputFormat::VideoMp4);
        assert_eq!(S2OutputFormat::parse("video/mp4").unwrap(), S2OutputFormat::VideoMp4);
        assert_eq!(S2OutputFormat::parse("h264").unwrap(), S2OutputFormat::VideoMp4);
        assert_eq!(S2OutputFormat::parse("fmp4").unwrap(), S2OutputFormat::VideoMp4);
        assert_eq!(S2OutputFormat::VideoMp4.as_mime(), "video/mp4");
        assert!(S2OutputFormat::AudioWav.is_media_stream());
        assert!(S2OutputFormat::VideoMp4.is_media_stream());
        assert!(!S2OutputFormat::ImagePng.is_media_stream());
        assert!(S2OutputFormat::ImageJpeg.prefers_jpeg());
        assert!(!S2OutputFormat::ImagePng.prefers_jpeg());
        assert_eq!(S2OutputFormat::ImagePng.as_wire_format(), None);
        assert_eq!(S2OutputFormat::VideoMp4.as_wire_format(), None);
        assert_eq!(
            S2OutputFormat::Wire(WireFormat::Cbor).as_wire_format(),
            Some(WireFormat::Cbor)
        );
        assert!(S2OutputFormat::parse("xml").is_err());
        for expected_clause in ["gain", "hw", "bitrate", "audio", "video", "loop"] {
            assert!(
                s2_codec()
                    .codec()
                    .describe()
                    .clauses
                    .iter()
                    .any(|c| c.name == expected_clause),
                "expected clause `{expected_clause}` to be registered"
            );
        }
    }
}
