use serde::{Deserialize, Serialize};
/// Per-NIC Wake-on-LAN capability & addressing observation (`system.power.wake_on_lan.inventory`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, linqr::Queryable)]
pub struct WolNicInfo {
    pub interface: String,
    pub mac: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ipv4_broadcast: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub wol_capable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub wol_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub detail: Option<String>,
}

/// Active delayed power operation currently scheduled on this host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPowerAction {
    pub action: String,
    pub scheduled_at_ms: u64,
    pub executes_at_ms: u64,
    pub delay_secs: u64,
    pub native_action: String,
}

/// Latest local dispatch claim. A successful request does not prove a power transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerDispatch {
    pub request: PendingPowerAction,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
}

/// Host power readiness, reboot-required state, WoL NIC inventory, and pending schedule (`system.power`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerStatus {
    pub reboot_required: bool,
    #[serde(default)]
    pub reboot_reasons: Vec<String>,
    pub supports_suspend: bool,
    #[serde(default)]
    pub wol_nics: Vec<WolNicInfo>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pending_action: Option<PendingPowerAction>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_dispatch: Option<PowerDispatch>,
}

/// Cached Wake-on-LAN addressing entry persisted locally so offline machines can be woken
/// even after they disappear from mDNS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, linqr::Queryable)]
pub struct WolCacheEntry {
    pub hostname: String,
    pub mac: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub broadcast_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub interface: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub os_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub wol_enabled: Option<bool>,
    pub last_seen_ms: u64,
}
