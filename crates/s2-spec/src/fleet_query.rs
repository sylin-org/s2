use crate::MachineCard;
use crate::observation::CoverageState;
use linqr_wire::{WireFilter, WireOp, WireQuery};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Explicit resource addressing in HTTP WireQuery envelopes.
pub const RESOURCE_QUERY_PROTOCOL_VERSION: u32 = 2;

/// Maximum concurrent peer requests issued during a single fleet fan-out.
pub const DEFAULT_FLEET_MAX_CONCURRENCY: usize = 8;

/// Structured failure taxonomy for per-peer fleet execution outcomes.
///
/// Keeps protocol mismatches, authorization denials, timeouts, transport/network failures,
/// capability boundaries, query validation errors, and successful empty results strictly distinct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetFailureKind {
    UnsupportedVersion,
    PolicyDenied,
    Timeout,
    TransportError,
    CapabilityUnavailable,
    QueryError,
    Unreachable,
    InvalidResponse,
}

impl FleetFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedVersion => "unsupported_version",
            Self::PolicyDenied => "policy_denied",
            Self::Timeout => "timeout",
            Self::TransportError => "transport_error",
            Self::CapabilityUnavailable => "capability_unavailable",
            Self::QueryError => "query_error",
            Self::Unreachable => "unreachable",
            Self::InvalidResponse => "invalid_response",
        }
    }
}

impl fmt::Display for FleetFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Ordering, limit, and aggregation scope for fleet-wide queries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetOrderScope {
    /// Each peer applies ordering and limits locally; results are grouped per peer.
    #[default]
    PerHost,
    /// Rows from queried peers are merged, sorted globally with deterministic host tie-breaking,
    /// and then capped by the global `take` limit (or aggregated for `count`/`exists`).
    Global,
}

impl FleetOrderScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PerHost => "per_host",
            Self::Global => "global",
        }
    }
}

impl fmt::Display for FleetOrderScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Execution outcome classification for each discovered peer during a fleet query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetPeerStatus {
    Queried,
    SkippedByCapability,
    Failed,
}

impl FleetPeerStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queried => "queried",
            Self::SkippedByCapability => "skipped_by_capability",
            Self::Failed => "failed",
        }
    }
}

/// Complete per-peer outcome record preserved in `FleetResult`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetPeerOutcome {
    pub host: String,
    pub status: FleetPeerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<FleetFailureKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<usize>,
}

/// Optional merged global view computed over per-host query rows when `scope == Global`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FleetAggregation {
    pub scope: FleetOrderScope,
    pub total_rows: usize,
    pub returned_rows: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Value>,
}

/// The same read-only envelope crosses HTTP, member IPC and fleet transports.
/// Commands may use monikers. Structured traffic always names a catalog resource.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceWireQuery {
    #[serde(
        default = "current_version",
        deserialize_with = "require_current_version"
    )]
    version: u32,
    #[serde(with = "canonical_resource")]
    pub resource: crate::ResourcePath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_key: Option<String>,
    #[serde(default)]
    pub wire_query: WireQuery,
    #[serde(default)]
    pub details: bool,
}

const fn current_version() -> u32 {
    RESOURCE_QUERY_PROTOCOL_VERSION
}
fn require_current_version<'de, D: serde::Deserializer<'de>>(de: D) -> Result<u32, D::Error> {
    let v = u32::deserialize(de)?;
    if v != RESOURCE_QUERY_PROTOCOL_VERSION {
        return Err(serde::de::Error::custom(
            "unsupported resource query version",
        ));
    }
    Ok(v)
}
mod canonical_resource {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        resource: &crate::ResourcePath,
        ser: S,
    ) -> Result<S::Ok, S::Error> {
        ser.serialize_str(resource.name())
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        de: D,
    ) -> Result<crate::ResourcePath, D::Error> {
        let path = String::deserialize(de)?;
        crate::ResourcePath::resolve(&path)
            .filter(|r| r.name() == path)
            .ok_or_else(|| {
                serde::de::Error::custom("expected a canonical system.* catalog resource")
            })
    }
}
impl ResourceWireQuery {
    pub fn new(
        resource: crate::ResourcePath,
        point_key: Option<String>,
        wire_query: WireQuery,
        details: bool,
    ) -> Self {
        Self {
            version: current_version(),
            resource,
            point_key,
            wire_query,
            details,
        }
    }
}

/// Sound De Morgan polarity analysis determining whether a `memory` [`WireFilter`]
/// conclusively requires `medium == "vram"` to hold for ANY matching row.
///
/// - Positive `medium == vram` => `true`
/// - Negative `medium != vram` (i.e. `not (medium != vram)`) => `true`
/// - `not (medium == vram)` => `false` (must NOT prune)
/// - `medium == vram or medium == dram` => `false` (must NOT prune)
/// - `not (medium == vram or medium == dram)` => `false` (must NOT prune)
/// - `not (medium != vram or available_mb < 1024)` => `!(a || b) == (!a && !b)` => `medium == vram && ...` => `true`
/// - `medium == vram and available_mb >= 4096` => `true`
/// - `medium in [vram]` => `true`; `medium in [vram, dram]` => `false`
pub fn wire_filter_conclusively_requires_vram(filter: &WireFilter) -> bool {
    filter_requires_vram_with_polarity(filter, true)
}

fn is_vram_literal(val: &Value) -> bool {
    val.as_str().is_some_and(|s| s.eq_ignore_ascii_case("vram"))
}

fn filter_requires_vram_with_polarity(filter: &WireFilter, positive: bool) -> bool {
    match filter {
        WireFilter::Predicate { field, op, value } => {
            if !field.eq_ignore_ascii_case("medium") {
                return false;
            }
            if positive {
                match op {
                    WireOp::Eq | WireOp::Ieq => value.as_ref().is_some_and(is_vram_literal),
                    WireOp::In => value
                        .as_ref()
                        .and_then(Value::as_array)
                        .is_some_and(|arr| !arr.is_empty() && arr.iter().all(is_vram_literal)),
                    _ => false,
                }
            } else {
                // Negated leaf: `!(medium != vram)` === `medium == vram`
                match op {
                    WireOp::Ne => value.as_ref().is_some_and(is_vram_literal),
                    _ => false,
                }
            }
        }
        WireFilter::And { and } => {
            if positive {
                // A && B requires VRAM if either A or B conclusively requires VRAM.
                and.iter()
                    .any(|sub| filter_requires_vram_with_polarity(sub, true))
            } else {
                // !(A && B) === (!A || !B): requires VRAM only if EVERY branch requires VRAM.
                !and.is_empty()
                    && and
                        .iter()
                        .all(|sub| filter_requires_vram_with_polarity(sub, false))
            }
        }
        WireFilter::Or { or } => {
            if positive {
                // A || B requires VRAM only if EVERY branch conclusively requires VRAM.
                !or.is_empty()
                    && or
                        .iter()
                        .all(|sub| filter_requires_vram_with_polarity(sub, true))
            } else {
                // !(A || B) === (!A && !B): requires VRAM if ANY negated branch requires VRAM.
                or.iter()
                    .any(|sub| filter_requires_vram_with_polarity(sub, false))
            }
        }
        WireFilter::Not { not } => filter_requires_vram_with_polarity(not, !positive),
    }
}

/// Evaluates whether a peer [`MachineCard`] can be conclusively pruned for a VRAM-requiring query.
///
/// Prunes ONLY when the card has complete observation coverage (`CoverageState::Available`),
/// reports `vram_mb == 0`, and has no `gpu` label claiming an unmeasured accelerator.
/// Peers with `Partial`/`Stale`/`Unavailable` coverage are NEVER pruned because their capability
/// state is not conclusively known.
pub fn can_conclusively_prune_peer_for_vram(card: &MachineCard) -> Option<String> {
    if card.coverage != CoverageState::Available {
        return None;
    }
    if card.vram_mb > 0 {
        return None;
    }
    let gpu_label = card.gpu.trim();
    if gpu_label.eq_ignore_ascii_case("none") {
        Some("confirmed no dedicated VRAM (vram_mb=0, complete card coverage)".to_owned())
    } else {
        // Peer advertises a GPU label with vram_mb=0 (e.g. integrated or unmeasured DRM counter);
        // do NOT conclusively prune!
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn contract_missing_card_evidence_cannot_prune() {
        let mut txt = vec![
            ("os".into(), "linux".into()),
            ("arch".into(), "x86_64".into()),
        ];
        for (key, value) in [("cov", "available"), ("gpu", "none"), ("vram", "0")] {
            let card = super::MachineCard::from_mdns_txt("fixture", "", 1, &txt).unwrap();
            assert!(super::can_conclusively_prune_peer_for_vram(&card).is_none());
            assert_eq!(card.health, crate::CardHealth::Indeterminate);
            txt.push((key.into(), value.into()));
        }
        let card = super::MachineCard::from_mdns_txt("fixture", "", 1, &txt).unwrap();
        assert!(super::can_conclusively_prune_peer_for_vram(&card).is_some());
    }

    #[test]
    fn resource_wire_contract_is_canonical_and_unambiguous() {
        let q = serde_json::json!({"resource":"system.service.inventory","wire_query":{}});
        let request: super::ResourceWireQuery = serde_json::from_value(q.clone()).unwrap();
        assert_eq!(request.resource, crate::ResourcePath::SERVICE_INVENTORY);
        let encoded = serde_json::to_value(&request).unwrap();
        assert_eq!(encoded["version"], 2);
        assert_eq!(encoded["resource"], q["resource"]);
        assert!(encoded.get("domain").is_none());
        for invalid in [
            serde_json::json!({"domain":"system.service.inventory"}),
            serde_json::json!({"resource":"system.service.inventory","version":1}),
            serde_json::json!({"resource":"service.inventory"}),
            serde_json::json!({"resource":"system.unknown"}),
            serde_json::json!({"resource":"system.service.inventory","cmd":"doctor"}),
        ] {
            assert!(serde_json::from_value::<super::ResourceWireQuery>(invalid).is_err())
        }
    }

    use super::*;
    use crate::{CardHealth, CardMode, CardTrust};
    use serde_json::json;

    fn leaf(field: &str, op: WireOp, value: Value) -> WireFilter {
        WireFilter::Predicate {
            field: field.into(),
            op,
            value: Some(value),
        }
    }

    #[test]
    fn mixed_and_or_not_vram_pruning_is_mathematically_sound() {
        // Positive simple equality -> true
        assert!(wire_filter_conclusively_requires_vram(&leaf(
            "medium",
            WireOp::Eq,
            json!("vram")
        )));

        // Positive conjunction -> true
        assert!(wire_filter_conclusively_requires_vram(&WireFilter::And {
            and: vec![
                leaf("medium", WireOp::Eq, json!("vram")),
                leaf("available_mb", WireOp::Ge, json!(4096)),
            ],
        }));

        // Disjunction with DRAM -> MUST NOT prune
        assert!(!wire_filter_conclusively_requires_vram(&WireFilter::Or {
            or: vec![
                leaf("medium", WireOp::Eq, json!("vram")),
                leaf("medium", WireOp::Eq, json!("dram")),
            ],
        }));

        // Disjunction where BOTH branches require VRAM -> safe to prune
        assert!(wire_filter_conclusively_requires_vram(&WireFilter::Or {
            or: vec![
                WireFilter::And {
                    and: vec![
                        leaf("medium", WireOp::Eq, json!("vram")),
                        leaf("available_mb", WireOp::Ge, json!(12288)),
                    ],
                },
                WireFilter::And {
                    and: vec![
                        leaf("medium", WireOp::Eq, json!("vram")),
                        leaf("total_mb", WireOp::Ge, json!(24576)),
                    ],
                },
            ],
        }));

        // Negation of medium=vram -> MUST NOT prune
        assert!(!wire_filter_conclusively_requires_vram(&WireFilter::Not {
            not: Box::new(leaf("medium", WireOp::Eq, json!("vram"))),
        }));

        // Double negation of medium=vram -> safe to prune
        assert!(wire_filter_conclusively_requires_vram(&WireFilter::Not {
            not: Box::new(WireFilter::Not {
                not: Box::new(leaf("medium", WireOp::Eq, json!("vram"))),
            }),
        }));

        // Negated inequality `not (medium != vram)` === `medium == vram` -> safe to prune
        assert!(wire_filter_conclusively_requires_vram(&WireFilter::Not {
            not: Box::new(leaf("medium", WireOp::Ne, json!("vram"))),
        }));

        // De Morgan: `not (medium != vram or available_mb < 4096)` === `medium == vram and available_mb >= 4096` -> true
        assert!(wire_filter_conclusively_requires_vram(&WireFilter::Not {
            not: Box::new(WireFilter::Or {
                or: vec![
                    leaf("medium", WireOp::Ne, json!("vram")),
                    leaf("available_mb", WireOp::Lt, json!(4096)),
                ],
            }),
        }));

        // De Morgan: `not (medium == vram and available_mb < 4096)` === `medium != vram or available_mb >= 4096` -> MUST NOT prune!
        assert!(!wire_filter_conclusively_requires_vram(&WireFilter::Not {
            not: Box::new(WireFilter::And {
                and: vec![
                    leaf("medium", WireOp::Eq, json!("vram")),
                    leaf("available_mb", WireOp::Lt, json!(4096)),
                ],
            }),
        }));

        // `medium in [vram]` -> true; `medium in [vram, dram]` -> false
        assert!(wire_filter_conclusively_requires_vram(&leaf(
            "medium",
            WireOp::In,
            json!(["vram"])
        )));
        assert!(!wire_filter_conclusively_requires_vram(&leaf(
            "medium",
            WireOp::In,
            json!(["vram", "dram"])
        )));
    }

    #[test]
    fn peer_pruning_requires_conclusive_coverage_and_no_unmeasured_gpu() {
        let mut card = MachineCard {
            id: "node-a".into(),
            address: "192.168.1.10".into(),
            port: 7722,
            os: "Linux".into(),
            distro: "Debian".into(),
            arch: "x86_64".into(),
            init: "systemd".into(),
            mode: CardMode::Ro,
            cpu_brand: "Intel".into(),
            cpu_cores: 4,
            cpu_threads: 8,
            dram_mb: 16_384,
            gpu: "none".into(),
            vram_mb: 0,
            storage_gb: 256,
            storage_buses: vec!["nvme".into()],
            caps: vec!["systemd".into()],
            health: CardHealth::Ok,
            anomalies: 0,
            coverage: CoverageState::Available,
            trust: CardTrust::Verified,
            https_url: String::new(),
        };
        assert!(can_conclusively_prune_peer_for_vram(&card).is_some());

        // Partial/Stale/Unavailable coverage must NEVER be pruned
        card.coverage = CoverageState::Partial;
        assert!(can_conclusively_prune_peer_for_vram(&card).is_none());

        card.coverage = CoverageState::Stale;
        assert!(can_conclusively_prune_peer_for_vram(&card).is_none());

        // Complete coverage, vram_mb == 0, but non-empty GPU name (unmeasured VRAM) -> must NOT prune
        card.coverage = CoverageState::Available;
        for missing in ["", "n/a", "unknown"] {
            card.gpu = missing.into();
            assert!(can_conclusively_prune_peer_for_vram(&card).is_none());
        }
        card.gpu = "AMD Radeon RX 7900 XTX".into();
        assert!(can_conclusively_prune_peer_for_vram(&card).is_none());
    }
}
