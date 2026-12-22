use crate::domains::ServiceStatus;
use crate::impact::ServiceImpactPlan;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Uniform outcome verbs on `service` lifecycle entities.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceVerb {
    start,
    stop,
    restart,
    enable,
    disable,
}

impl ServiceVerb {
    pub fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "start" => Some(Self::start),
            "stop" => Some(Self::stop),
            "restart" => Some(Self::restart),
            "enable" => Some(Self::enable),
            "disable" => Some(Self::disable),
            _ => None,
        }
    }

    pub fn expected_post_status(self) -> Option<ServiceStatus> {
        match self {
            Self::start | Self::restart => Some(ServiceStatus::up),
            Self::stop => Some(ServiceStatus::down),
            Self::enable | Self::disable => None,
        }
    }

    pub fn expected_post_state_label(&self) -> &'static str {
        match self {
            Self::start | Self::restart => "up",
            Self::stop => "down",
            Self::enable => "auto",
            Self::disable => "disabled",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::start => "start",
            Self::stop => "stop",
            Self::restart => "restart",
            Self::enable => "enable",
            Self::disable => "disable",
        }
    }
}

#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceiptOutcome {
    planned_dry_run,
    converged,
    already_satisfied,
    elevation_required,
    timeout_unconverged,
    unsupported_backend,
    failed,
}

/// Transactional mutation plan / post-condition convergence receipt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MutationReceipt {
    pub domain: String,
    pub entity_id: String,
    pub verb: String,
    pub dry_run: bool,
    pub outcome: ReceiptOutcome,
    pub converged: bool,
    pub backend: String,
    pub elevation_required: bool,
    pub pre_status: String,
    pub post_status: String,
    pub expected_status: String,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub blast_radius_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub blast_radius: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<ServiceImpactPlan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub horizontal_routes: Vec<String>,
    pub message: String,
    pub native_action: String,
    pub inspect_native: String,
}

/// Reactive stream event kind emitted by `s2 watch ...` and `/api/watch/...`.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamEventKind {
    snapshot,
    added,
    changed,
    removed,
    heartbeat,
}

/// Single event frame emitted on NDJSON CLI streams and Web Server-Sent Events (SSE).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct S2StreamEvent {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub domain: String,
    pub event: StreamEventKind,
    pub key: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub changed_fields: Vec<String>,
    pub row: Value,
}
