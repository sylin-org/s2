//! S²'s hyper-terse, load-once hot LinqR query codec bootloader.
//!
//! Registers every S² `#[derive(Queryable)]` entity and declarative host clause
//! **once** per process inside a shared [`HotCodecCache`] (`256` prepared entries),
//! powering Shell-Native LINQ parsing, typo-aware diagnostics, self-describing
//! dialect export (`CodecDescriptor`), and zero-`protoc` binary wire encoding
//! (JSON, NDJSON, CBOR, CBOR-Seq, Protobuf v3, SSE).

use crate::adapter::S2Error;
use linqr_codec::{Clause, Codec, CodecErgonomics, CodecError};
use s2_spec::{Catalog, PolicyVerb, ResourcePath, TrustRing};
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
    ("system.process.inventory", "pid", "id"),
    ("system.service/k.dependencies", "target", "target_id"),
    ("system.service/k.dependencies", "service", "service_id"),
];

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
        for node in Catalog::nodes() {
            let Some(schema)=node.schema.map(|f|f()) else {continue};
            let entity=node.path;
            builder=builder.schema(entity,&[],schema);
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
pub use s2_spec::S2OutputFormat;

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
                message: format!(
                    "unknown entity `{entity}` at bytes {}..{}",
                    span.start, span.end
                ),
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
            hint: hint
                .unwrap_or_else(|| "Check query syntax with `s2 help` or `s2 describe`.".into()),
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
    pub fn describe_tool_for_entity(&self, entity: &str) -> Option<serde_json::Value> {
        let resource = ResourcePath::resolve(entity)?;
        let n = resource.node();
        let policy = self.policy();
        let verb = if n.verbs.contains(&PolicyVerb::Read) {
            PolicyVerb::Read
        } else {
            PolicyVerb::Stream
        };
        if !policy
            .effective_ceiling(n.path, verb, self.caller_read_only)
            .allows(self.caller_ring)
        {
            return None;
        }
        let mut tool = n.describe?(
            resource,
            self.caller_ring,
            &policy,
            crate::DEFAULT_WIRE_LIMITS,
        );
        if self.caller_ring != TrustRing::Local {
            // Projection-only fields are masked and must not be advertised as operands.
            let hidden: Vec<_> = tool["inputSchema"]["x-linqr-entity"]["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, field)| field["x-linqr-usages"] == serde_json::json!(["project"]))
                .map(|(name, _)| name.clone())
                .collect();
            if !hidden.is_empty() {
                crate::context::hide_projection_only(&mut tool, &hidden);
            }
        }
        Some(tool)
    }

    /// Describe only columns offered to this caller, without changing the shared hot codec.
    pub fn permitted_codec_descriptor(&self) -> CodecDescriptor {
        let mut descriptor = self.codec_descriptor();
        for entity in &mut descriptor.entities {
            let tool = self.describe_tool_for_entity(&entity.name);
            entity.columns.retain(|column| {
                tool.as_ref().is_some_and(|tool| {
                    tool["inputSchema"]["x-linqr-entity"]["properties"]
                        .get(&column.name)
                        .is_some()
                })
            });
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
            (
                vec!["id".into(), "name".into()],
                "Valid fields for `where`: id, name",
            ),
            (vec![], "Remove the `where` clause."),
        ] {
            let err = codec_err_to_s2(CodecError::DisallowedField {
                entity: "system.process.inventory".into(),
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
                "field `command` is not allowed in `where` on `system.process.inventory` (bytes 6..13)"
            );
            assert_eq!(hint, expected_hint);
        }
    }

    #[test]
    fn s2_codec_boots_with_all_entities_clauses_and_hot_cache() {
        let cache = s2_codec();
        let desc = cache.codec().describe();

        for node in Catalog::nodes() {
            assert_eq!(
                cache.codec().schema(node.path).is_some(),
                node.schema.is_some(),
                "{}",
                node.path
            );
        }
        for alias in [
            "pools",
            "deps",
            "event",
            "lan",
            "processes",
            "services",
            "screen.capture",
        ] {
            assert!(cache.codec().resolve_entity(alias).is_none(), "{alias}");
        }

        // Verify declared host clauses
        assert!(desc.clauses.len() >= 13);
        let comp = desc
            .clauses
            .iter()
            .find(|c| c.name == "compression")
            .expect("compression clause");
        assert_eq!(
            comp.allowed_values,
            vec!["auto", "lossless", "lossy", "none"]
        );

        // Hot cache decodes & hits on second call
        let first = cache
            .decode_hot(
                "system.process.inventory",
                "where name = s2.exe take 5 as protobuf",
                0,
            )
            .unwrap();
        let second = cache
            .decode_hot(
                "system.process.inventory",
                "where name = s2.exe take 5 as protobuf",
                0,
            )
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(first.clauses.value("as"), Some("protobuf"));
        assert_eq!(first.query.take, Some(5));
        assert!(cache.stats().hits >= 1);

        // Proto3 schema generation works for registered entities
        let proto = cache
            .codec()
            .proto_schema("system.process.inventory", Some("s2.v1"))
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
        assert_eq!(
            S2OutputFormat::parse("wav").unwrap(),
            S2OutputFormat::AudioWav
        );
        assert_eq!(
            S2OutputFormat::parse("wave").unwrap(),
            S2OutputFormat::AudioWav
        );
        assert_eq!(
            S2OutputFormat::parse("audio/wav").unwrap(),
            S2OutputFormat::AudioWav
        );
        assert_eq!(
            S2OutputFormat::parse("audio/x-wav").unwrap(),
            S2OutputFormat::AudioWav
        );
        assert_eq!(S2OutputFormat::AudioWav.as_mime(), "audio/wav");
        assert_eq!(
            S2OutputFormat::parse("aac").unwrap(),
            S2OutputFormat::AudioAac
        );
        assert_eq!(
            S2OutputFormat::parse("audio/aac").unwrap(),
            S2OutputFormat::AudioAac
        );
        assert_eq!(
            S2OutputFormat::parse("audio/mp4").unwrap(),
            S2OutputFormat::AudioAac
        );
        assert_eq!(S2OutputFormat::AudioAac.as_mime(), "audio/aac");
        assert_eq!(
            S2OutputFormat::parse("mp3").unwrap(),
            S2OutputFormat::AudioMp3
        );
        assert_eq!(
            S2OutputFormat::parse("audio/mpeg").unwrap(),
            S2OutputFormat::AudioMp3
        );
        assert_eq!(
            S2OutputFormat::parse("audio/mp3").unwrap(),
            S2OutputFormat::AudioMp3
        );
        assert_eq!(S2OutputFormat::AudioMp3.as_mime(), "audio/mpeg");
        assert_eq!(
            S2OutputFormat::parse("mp4").unwrap(),
            S2OutputFormat::VideoMp4
        );
        assert_eq!(
            S2OutputFormat::parse("video/mp4").unwrap(),
            S2OutputFormat::VideoMp4
        );
        assert_eq!(
            S2OutputFormat::parse("h264").unwrap(),
            S2OutputFormat::VideoMp4
        );
        assert_eq!(
            S2OutputFormat::parse("fmp4").unwrap(),
            S2OutputFormat::VideoMp4
        );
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
