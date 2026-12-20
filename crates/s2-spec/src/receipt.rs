use crate::domains::ServiceStatus;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Uniform outcome verbs on `service` lifecycle entities.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceVerb {
    start,
    stop,
    restart,
}

impl ServiceVerb {
    pub fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "start" => Some(Self::start),
            "stop" => Some(Self::stop),
            "restart" => Some(Self::restart),
            _ => None,
        }
    }

    pub fn expected_post_status(self) -> ServiceStatus {
        match self {
            Self::start | Self::restart => ServiceStatus::up,
            Self::stop => ServiceStatus::down,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::start => "start",
            Self::stop => "stop",
            Self::restart => "restart",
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
    pub message: String,
    pub native_action: String,
    pub inspect_native: String,
}

/// Reactive stream event kind emitted by `s2 this watch ...` and `/api/watch/...`.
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
