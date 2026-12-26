//! S²'s hyper-terse, load-once hot LinqR query codec bootloader.
//!
//! Registers every S² `#[derive(Queryable)]` entity and declarative host clause
//! **once** per process inside a shared [`HotCodecCache`] (`256` prepared entries),
//! powering Shell-Native LINQ parsing, typo-aware diagnostics, self-describing
//! dialect export (`CodecDescriptor`), and zero-`protoc` binary wire encoding
//! (JSON, NDJSON, CBOR, CBOR-Seq, Protobuf v3, SSE).

use crate::adapter::S2Error;
use linqr::entity::Queryable;
use linqr_codec::{Clause, Codec, CodecErgonomics, CodecError};
use s2_spec::{
    AudioDeviceRecord, AudioSpectrumScalar, ClipboardMimeEntry, ConsoleVtRecord, DeviceExport,
    DeviceRecord, DisplayMonitorRecord, DisplayPreviewScalar, MachineCard, MemoryPool,
    MetricSample, NamespaceCapabilityRow, PackageRecord, ProcessRecord, ServiceDependency,
    ServiceRecord, SocketBinding, StorageVolume, SystemEventRecord,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

pub use linqr_codec::{CodecDescriptor, DecodedQuery, HotCodecCache, HotCodecStats, WireFormat};

/// Bounded hot prepared-query cache capacity for S².
pub const S2_CODEC_CACHE_CAPACITY: usize = 256;

static S2_CODEC: OnceLock<Arc<HotCodecCache>> = OnceLock::new();
static S2_POLICY_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Returns the current monotonic policy epoch used to key cached query plans in [`HotCodecCache`].
pub fn current_policy_epoch() -> u64 {
    S2_POLICY_EPOCH.load(Ordering::Acquire)
}

/// Advance the epoch so new scoped lookups cannot reuse stale plans.
pub fn bump_policy_epoch() -> u64 {
    S2_POLICY_EPOCH.fetch_add(1, Ordering::AcqRel) + 1
}

pub(super) const COLUMN_ALIASES: &[(&str, &str, &str)] = &[
    ("processes", "pid", "id"),
    ("dependencies", "target", "target_id"),
    ("dependencies", "service", "service_id"),
];

// Keep each schema and its typed permit constructor together.
struct RegisteredEntity {
    name: &'static str,
    aliases: &'static [&'static str],
    schema: &'static linqr::entity::Schema,
    describe: fn(&crate::S2Engine, s2_spec::CanonicalDomain, &str) -> serde_json::Value,
}

fn registry() -> &'static [RegisteredEntity] {
    fn entity<T: Queryable>(name: &'static str, aliases: &'static [&'static str]) -> RegisteredEntity {
        RegisteredEntity {
            name, aliases, schema: T::schema(), describe: crate::S2Engine::permitted_tool::<T>,
        }
    }
    static ENTITIES: OnceLock<Vec<RegisteredEntity>> = OnceLock::new();
    ENTITIES.get_or_init(|| {
        vec![
            // ---- Queryable S² Core Domains & Sub-Collections ----
            entity::<ProcessRecord>("processes", &[]),
            entity::<ServiceRecord>("services", &[]),
            entity::<ServiceDependency>("dependencies", &["deps"]),
            entity::<DeviceRecord>("devices", &[]),
            entity::<DeviceExport>("exports", &[]),
            entity::<MemoryPool>("memory", &["pools"]),
            entity::<StorageVolume>("storage", &[]),
            entity::<SocketBinding>("sockets", &[]),
            entity::<MetricSample>("metrics", &[]),
            entity::<MachineCard>("lan", &[]),
            entity::<NamespaceCapabilityRow>("capabilities", &[]),
            // ---- Tier-0 Capability Collections & Reactive Streams ----
            entity::<AudioDeviceRecord>("system.audio.devices", &[
                    "audio.devices",
                    "system.audio.devices.playback",
                    "system.audio.devices.recording",
                ]),
            entity::<ClipboardMimeEntry>("system.clipboard.mime", &["clipboard.mime"]),
            entity::<DisplayMonitorRecord>("system.display.monitors", &[
                    "display.monitors",
                    "display.monitor",
                    "screen.monitors",
                    "screen.monitor",
                ]),
            entity::<ConsoleVtRecord>("system.console.vts", &["console.vts", "tty.vts"]),
            entity::<s2_spec::PowerTelemetry>("system.power.telemetry", &["power.telemetry"]),
            entity::<s2_spec::ThermalReading>("system.power.thermal", &["power.thermal"]),
            entity::<s2_spec::BatteryReading>("system.power.batteries", &["power.batteries"]),
            entity::<s2_spec::PowerCoverage>("system.power.coverage", &["power.coverage"]),
            entity::<s2_spec::Condition>("system.conditions", &["conditions"]),
            entity::<s2_spec::DiagnosticReading>("system.diagnostics", &["diagnostics"]),
            entity::<s2_spec::PowerInhibitor>("system.power.inhibitors", &["power.inhibitors"]),
            entity::<s2_spec::PowerReadiness>("system.power.readiness", &["power.readiness"]),
            entity::<s2_spec::PowerEvent>("system.power.history", &["power.history"]),
            entity::<s2_spec::PackageSuggestion>("system.packages.suggestions", &["packages.suggestions", "pkg.suggestions", "package.suggestions"]),
            entity::<PackageRecord>("system.packages", &[
                    "packages",
                    "package",
                    "pkg",
                    "system.packages.updates",
                    "packages.updates",
                    "pkg.updates",
                ]),
            entity::<AudioSpectrumScalar>("audio.spectrum", &["system.audio.spectrum"]),
            entity::<DisplayPreviewScalar>("display.capture", &[
                    "system.display.capture",
                    "screen.capture",
                    "display.preview",
                    "system.display.preview",
                    "screen.preview",
                ]),
            entity::<s2_spec::CapabilityTransition>("system.capability.transitions", &["capability.transitions"]),
            entity::<SystemEventRecord>("system.events", &["events", "event"]),
            entity::<crate::resource_models::Battery>("system.power.battery", &[]),
            entity::<crate::resource_models::Battery>("system.power.battery.inventory", &[]),
            entity::<crate::resource_models::Endpoint>("system.audio.playback", &[]),
            entity::<crate::resource_models::Endpoint>("system.audio.recording", &[]),
            entity::<crate::resource_models::Power>("system.power", &[]),
            entity::<crate::resource_models::Cpu>("system.compute.cpu", &[]),
            entity::<s2_spec::SessionEntry>("system.session.inventory", &[]),
            entity::<s2_spec::PackageManagerInfo>("system.package.manager.inventory", &[]),
            entity::<s2_spec::WolNicInfo>("system.power.wake_on_lan.inventory", &[]),
            entity::<s2_spec::WolCacheEntry>("system.power.wake_on_lan.cache", &[]),
            entity::<crate::resource_models::InventorySummary>("resource_summary", &[]),
        ]
    })
}

/// Returns S²'s process-wide, load-once hot [`HotCodecCache`].
///
/// Built declaratively on first access and shared lock-free across CLI, HTTP,
/// SSE, and MCP threads for the lifetime of the process.
pub fn s2_codec() -> &'static Arc<HotCodecCache> {
    S2_CODEC.get_or_init(|| {
        let mut builder = Codec::builder().ergonomics(CodecErgonomics {
            analytics: true,
            merge_multiple_where: true,
            case_insensitive_string_ops: true,
            normalize_enum_hyphens: true,
        });
        for &RegisteredEntity { name: entity, aliases, schema, .. } in registry() {
            builder = builder.schema(entity, aliases, schema);
            // Only expose a short name if it uniquely identifies this nested column.
            for column in &schema.columns {
                if let [_, .., leaf] = column.path.as_slice()
                    && !linqr_codec::is_reserved_keyword(leaf)
                    && schema.columns.iter().filter(|c| c.path.last()
                        .is_some_and(|name| name.eq_ignore_ascii_case(leaf))).count() == 1
                {
                    builder = builder.column_alias(entity, leaf, &column.path.join("."));
                }
            }
        }
        for &(entity, alias, field) in COLUMN_ALIASES {
            builder = builder.column_alias(entity, alias, field);
        }
        let codec = builder
            .clause(Clause::flag("details").aliases(&["--details"]).doc("Show full column set and extended diagnostic fields."))
            .clause(Clause::flag("changes_only").aliases(&[
                    "--changes-only",
                    "changes-only",
                    "--no-initial",
                    "no-initial",
                    "no_initial",
                ]).doc("Skip initial snapshot emission on watch streams; emit deltas only."))
            .clause(Clause::flag("dry_run").aliases(&["--dry-run", "dry-run", "--plan"]).doc("Preview a mutation or action without applying OS changes."))
            .clause(Clause::keyword("as").aliases(&["--as", "format"]).doc("Select wire or media output format (json, ndjson, cbor, cbor-seq, protobuf, proto, sse, multipart, text/plain, text/x-ansi, image/png, image/jpeg, wav, aac, mp3, mp4).").hint("format|mime"))
            .clause(Clause::keyword("every").aliases(&["--every", "interval"]).doc("Sampling or polling cadence for watch streams (e.g. 500ms, .5s, 2s).").hint("duration"))
            .clause(Clause::keyword("within").aliases(&["--within", "timeout", "for"]).doc("Maximum wall-clock duration for a watch stream (e.g. 5s, 1m).").hint("duration"))
            .clause(Clause::key_value("width").aliases(&["--width"]).doc("Target pixel width for display capture downscaling (32..=3840).").hint("32..=3840"))
            .clause(Clause::key_value("mode").aliases(&["--mode"]).doc("Display capture color mode.").values(&["rgb", "gray"]))
            .clause(Clause::key_value("compression").aliases(&["--compression"]).doc("Display image compression tier (auto defaults to lossless PNG unless JPEG is requested).").values(&["auto", "lossless", "lossy", "none"]))
            .clause(Clause::key_value("bins").aliases(&["--bins"]).doc("Log-spaced perceptual FFT bin count for audio.spectrum.").values(&["3", "8", "16", "24", "32"]))
            .clause(Clause::key_value("channels").aliases(&["--channels"]).doc("Audio channel mixing layout alias.").values(&["mono", "stereo", "quad", "5.1", "7.1", "native"]))
            .clause(Clause::key_value("layout").aliases(&["--layout"]).doc("Audio channel mixing layout for audio.spectrum.").values(&["mono", "stereo", "quad", "5.1", "7.1", "native"]))
            .clause(Clause::key_value("gain").aliases(&["--gain"]).doc("Audio track linear gain multiplier (e.g. 0.0..=4.0, default 1.0).").hint("0.0..=4.0"))
            .clause(Clause::key_value("hw").aliases(&["--hw"]).doc("Hardware video encoder acceleration preference (auto, on, off).").values(&["auto", "on", "off"]))
            .clause(Clause::key_value("bitrate").aliases(&["--bitrate"]).doc("Target video encoder bitrate in kbps or Mbps (e.g. 4000, 2500k, 4M).").hint("kbps|2M"))
            .clause(Clause::key_value("audio").aliases(&["--audio"]).doc("Enable or disable audio track on bundled file media sources.").values(&["on", "off"]))
            .clause(Clause::key_value("video").aliases(&["--video"]).doc("Enable or disable video track on bundled file media sources.").values(&["on", "off"]))
            .clause(Clause::key_value("loop").aliases(&["--loop"]).doc("Loop finite file media sources continuously.").values(&["true", "false"]))
            .clause(Clause::nested("having").doc("Filter parent entities by a nested sub-collection query (pools, exports, dependencies)."))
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
        CodecError::Refused(_) | CodecError::UnhandledClause { .. } => S2Error::Parse {
            message: err.to_string(),
            hint: "Check the allowed fields and clauses for this command.".into(),
        },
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
        CodecError::DisallowedField {
            entity,
            field,
            clause,
            valid_fields,
            span,
        } => S2Error::Parse {
            message: format!(
                "field `{field}` is not allowed in `{clause}` on `{entity}` (bytes {}..{})",
                span.start, span.end
            ),
            hint: if valid_fields.is_empty() {
                format!("Remove the `{clause}` clause.")
            } else {
                format!("Valid fields for `{clause}`: {}", valid_fields.join(", "))
            },
        },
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

impl crate::S2Engine {
    /// Resolve aliases through the same registry used by the shell decoder.
    pub fn describe_tool_for_entity(&self, entity: &str) -> Option<serde_json::Value> {
        use s2_spec::*;
        if entity == "card" {
            return Some(self.permitted_tool::<MachineCard>(CanonicalDomain::Card, entity));
        }
        let name = crate::codec::s2_codec().codec().resolve_entity(entity)?;
        let domain = match name {
            "dependencies" => CanonicalDomain::Services,
            "exports" => CanonicalDomain::Devices,
            _ => CanonicalDomain::parse(name).unwrap_or(CanonicalDomain::Capabilities),
        };
        if domain == CanonicalDomain::Capabilities && name != "capabilities" {
            let source = match entity {
                "system.audio.devices.recording" | "system.audio.devices.playback" => entity,
                "system.packages.updates" | "packages.updates" | "pkg.updates" => "system.packages.updates",
                "display.preview" | "system.display.preview" | "screen.preview" => "system.display.preview",
                _ => match name {
                "display.capture" => "system.display.capture",
                "audio.spectrum" => "system.audio.spectrum",
                _ => name,
                },
            };
            if !self.policy().effective_ceiling(source, PolicyVerb::Read, self.caller_read_only)
                .allows(self.caller_ring)
            {
                return None;
            }
        }
        let entry = registry().iter().find(|entry| entry.name == name)?;
        Some((entry.describe)(self, domain, name))
    }

    /// Describe only columns offered to this caller, without changing the shared hot codec.
    pub fn permitted_codec_descriptor(&self) -> CodecDescriptor {
        let mut descriptor = self.codec_descriptor();
        for entity in &mut descriptor.entities {
            let tool = self.describe_tool_for_entity(&entity.name);
            entity.columns.retain(|column| tool.as_ref().is_some_and(|tool| {
                tool["inputSchema"]["x-linqr-entity"]["properties"].get(&column.name).is_some()
            }));
        }
        descriptor
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disallowed_field_hints_use_only_clause_permitted_fields() {
        for (valid_fields, expected_hint) in [
            (vec!["id".into(), "name".into()], "Valid fields for `where`: id, name"),
            (vec![], "Remove the `where` clause."),
        ] {
            let err = codec_err_to_s2(CodecError::DisallowedField {
                entity: "processes".into(),
                field: "command".into(),
                clause: "where",
                valid_fields,
                span: linqr_codec::Span { start: 6, end: 13 },
            });
            let S2Error::Parse { message, hint } = err else {
                panic!("expected a parse error");
            };
            assert_eq!(
                message,
                "field `command` is not allowed in `where` on `processes` (bytes 6..13)"
            );
            assert_eq!(hint, expected_hint);
        }
    }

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
