use serde::{Deserialize, Serialize};
/// Single active interactive or remote login session observed on the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, linqr::Queryable)]
pub struct SessionEntry {
    pub id: String,
    pub user: String,
    pub session_type: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub seat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tty: Option<String>,
    pub state: String,
    pub uptime_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub started_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub locked: Option<bool>,
    pub remote: bool,
}

/// Aggregated host interactive session state (`system.session`), distinguishing
/// `session.uptime` from kernel `system.uptime`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOverview {
    pub active_count: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub primary_user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub uptime_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub started_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub locked: Option<bool>,
    pub lock_supported: bool,
    #[serde(default)]
    pub sessions: Vec<SessionEntry>,
}

/// S² daemon / substrate runtime metadata (`system.substrate`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateInfo {
    pub version: String,
    pub pid: u32,
    pub uptime_secs: u64,
    pub started_at_ms: u64,
    pub init_supervisor: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub binary_path: Option<String>,
    pub restart_supported: bool,
    pub elevation: String,
    pub caller_user: String,
}
