//! Power resource contracts.
mod operator;
pub use operator::*;
mod telemetry;
pub use telemetry::*;
mod projection;
pub use projection::*;

use crate::PolicyVerb::*;
use crate::catalog::*;
const POWER_REBOOT_PARAMS: &[StaticParam] = &[StaticParam {
    name: "delay",
    value_type: ParamType::String,
    required: false,
    default: Some("2s"),
    description: "Optional handoff delay before execution (default 2s; e.g. `delay=15s`, `delay=5m`).",
}];
const POWER_CANCEL_PARAMS: &[StaticParam] = &[StaticParam {
    name: "scope",
    value_type: ParamType::String,
    required: false,
    default: Some("local"),
    description: "Cancel only this service's timer by default. scope=os requests a native shutdown abort where supported.",
}];
const POWER_WAKE_PARAMS: &[StaticParam] = &[StaticParam {
    name: "target",
    value_type: ParamType::String,
    required: true,
    default: None,
    description: "Target MAC address or cached fleet hostname.",
}];
#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[
        ActionBinding::direct("system.power.policy", "awake", "system.power.policy.awake", TargetCardinality::Singleton),
        ActionBinding::direct("system.power.policy", "restore", "system.power.policy.restore", TargetCardinality::Singleton),
        ActionBinding::direct("system.power", "reboot", "system.power.reboot", TargetCardinality::Singleton),
        ActionBinding::direct("system.power", "shutdown", "system.power.shutdown", TargetCardinality::Singleton),
        ActionBinding::direct("system.power", "suspend", "system.power.suspend", TargetCardinality::Singleton),
        ActionBinding::direct("system.power", "cancel", "system.power.cancel", TargetCardinality::Singleton),
        ActionBinding::direct("system.power", "wake", "system.power.wake", TargetCardinality::Singleton),
    ],
    name: "power",
    nodes: &[
        node("system.power", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<Power>()), "Unified summary of status, plan, supply, sleep, battery and pending operations. Preserve a queryable projection.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.power.source", Shape::Read, &[Read], "enum", Access::Shared, None, "External, battery or mixed. Unknown when unresolved. Protect draining loads even when an adapter is online.").native(),
        node("system.power.external.online", Shape::Read, &[Read], "bool", Access::Shared, None, "External supply reported online. Keep physical connection separate if observable.").inherit("system.power.source"),
        node("system.power.policy", Shape::Read, &[Read], "PowerPolicyReport", Access::Shared, None, "Inspect unattended sleep settings.").next(&["awake","restore"]).native(),
        node("system.power.policy.awake",Shape::Action,&[Run],"receipt",Access::Shared,None,"Keep this machine awake and save its previous settings.").admin().native(),
        node("system.power.policy.restore",Shape::Action,&[Run],"receipt",Access::Shared,None,"Restore the saved settings on this machine.").admin().native(),
        node("system.power.plan", Shape::Read, &[Read], "string", Access::Shared, None, "Selected OS power plan.").inherit("system.power.source"),
        node("system.power.governor", Shape::Read, &[Read], "string", Access::Shared, None, "Report governor only when identifiable.").inherit("system.power.source"),
        node("system.power.sleep.states", Shape::Read, &[Read], "set", Access::Shared, None, "Advertised sleep modes with documented OS mapping.").inherit("system.power.source"),
        node("system.power.sleep.supported", Shape::Read, &[Read], "bool", Access::Shared, None, "OS support for suspend.").inherit("system.power.source"),
        node("system.power.sleep.available", Shape::Read, &[Read], "bool", Access::Shared, None, "Current suspend availability. Use readiness for inhibitor assessment.").inherit("system.power.source"),
        node("system.power.hibernate.available", Shape::Read, &[Read], "bool", Access::Shared, None, "Observation only. No new hibernate action.").inherit("system.power.source"),
        node("system.power.inhibitors", Shape::Table, &[Read], "PowerInhibitor", Access::Shared, Some(crate::catalog::bind::<crate::PowerInhibitor>()), "Scope, effect and holder class. Do not expose unfiltered application reasons.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.power.history", Shape::Table, &[Read], "PowerEvent", Access::Shared, Some(crate::catalog::bind::<crate::PowerEvent>()), "Ordered evidence of boots and endings. A missing record cannot establish a crash.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.power.coverage", Shape::Table, &[Read], "PowerCoverage", Access::Shared, Some(crate::catalog::bind::<crate::PowerCoverage>()), "Per-feature coverage view backed by the same evidence as details.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.power.readiness", Shape::Root, &[Read], "PowerReadiness", Access::Shared, Some(crate::catalog::bind::<crate::PowerReadiness>()), "Retain sleep, wake, workload, history and evidence columns as a queryable summary.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.power.reboot_required", Shape::Read, &[Read], "bool", Access::Shared, None, "Scalar. Reasons move to the adjacent property and details.").inherit("system.power.source"),
        node("system.power.reboot_reasons", Shape::Read, &[Read], "string list", Access::Shared, None, "Known reasons, with observed coverage.").inherit("system.power.source"),
        node("system.power.pending", Shape::Read, &[Read], "PendingPowerAction", Access::Shared, None, "The scheduled transition, origin and timing.").inherit("system.power.source"),
        node("system.power.wake_on_lan", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Readiness and qualifying interface count.").inherit("system.power.wake_on_lan.inventory").key("interface"),
        node("system.power.wake_on_lan.inventory", Shape::Inventory, &[Read], "WolNicInfo", Access::Shared, Some(crate::catalog::bind::<crate::WolNicInfo>()), "Key by interface within this host. Protect addressing details.").native().watch(WatchContract::new(WatchKind::State)).key("interface"),
        node("system.power.wake_on_lan.cache", Shape::Table, &[Read], "WolCacheEntry", Access::Shared, Some(crate::catalog::bind::<crate::WolCacheEntry>()), "Last-seen targets, age and origin. Never authority for peer trust.").watch(WatchContract::new(WatchKind::State)),
        node("system.power.reboot", Shape::Action, &[Run], "receipt", Access::Shared, None, "Schedule a host reboot. Preserve delay and cancellation.").params(POWER_REBOOT_PARAMS).admin().native().setup(&["priv.sudo", "privileges.uac"]),
        node("system.power.shutdown", Shape::Action, &[Run], "receipt", Access::Shared, None, "Schedule shutdown.").params(POWER_REBOOT_PARAMS).admin().native().setup(&["priv.sudo", "privileges.uac"]),
        node("system.power.suspend", Shape::Action, &[Run], "receipt", Access::Shared, None, "Suspend action. sleep is the proposed observation branch.").params(POWER_REBOOT_PARAMS).native().setup(&["priv.sudo", "privileges.uac"]),
        node("system.power.cancel", Shape::Action, &[Run], "receipt", Access::Shared, None, "Cancel a pending power action.").params(POWER_CANCEL_PARAMS).admin().native().setup(&["priv.sudo", "privileges.uac"]),
        node("system.power.wake", Shape::Action, &[Run], "receipt", Access::Shared, None, "Send a Wake-on-LAN packet to an explicit or resolved target.").params(POWER_WAKE_PARAMS).native().setup(&["priv.sudo", "privileges.uac"]),
        node("system.thermal", Shape::Root, &[Read], "object", Access::Shared, None, "Temperature coverage and pressure summary across CPU, GPU and zones.").inherit("system.thermal.readings"),
        node("system.thermal.readings", Shape::Table, &[Read], "ThermalReading", Access::Shared, Some(crate::catalog::bind::<crate::ThermalReading>()), "Temperature, limits, headroom, throttling and component. Sensor labels need not be unique.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.thermal.pressure", Shape::Read, &[Read], "enum", Access::Shared, None, "Project the same assessment used by readiness and suitability.").inherit("system.thermal.readings"),
        node("system.power.battery", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<Battery>()), "Summary with inventory coverage, including hosts with no readable packs.").inherit("system.power.battery.inventory"),
        node("system.power.battery.inventory", Shape::Inventory, &[Read], "BatteryReading", Access::Shared, Some(crate::catalog::bind::<Battery>()), "Observed system packs only. Exclude peripheral batteries and UPS devices. Use opaque IDs scoped to the observation.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.power.battery.supported", Shape::Read, &[Read], "bool", Access::Shared, None, "Hardware capability with independent evidence.").inherit("system.power.source"),
        node("system.power.battery.present", Shape::Read, &[Read], "bool", Access::Shared, None, "Any confirmed pack establishes presence. Absence requires a current complete negative.").inherit("system.power.source"),
        node("system.power.battery.count", Shape::Read, &[Read], "integer", Access::Shared, None, "Confirmed installed total. Observed lower bounds belong in details.").inherit("system.power.source"),
        node("system.power.battery.state", Shape::Read, &[Read], "enum", Access::Shared, None, "Charging, discharging, full, idle or mixed. Unknown when evidence is insufficient.").inherit("system.power.source"),
        node("system.power.battery.charge", Shape::Read, &[Read], "percent", Access::Shared, None, "Aggregate usable energy divided by current full energy × 100.").inherit("system.power.source"),
        node("system.power.battery.capacity", Shape::Read, &[Read], "Wh", Access::Shared, None, "Usable capacity at full charge, summed over a complete set.").inherit("system.power.source"),
        node("system.power.battery.design_capacity", Shape::Read, &[Read], "Wh", Access::Shared, None, "Rated design capacity. Sum compatible packs.").inherit("system.power.source"),
        node("system.power.battery.energy", Shape::Read, &[Read], "Wh", Access::Shared, None, "Energy currently stored. Sum compatible packs.").inherit("system.power.source"),
        node("system.power.battery.health", Shape::Read, &[Read], "percent", Access::Shared, None, "Total full divided by total design capacity × 100.").inherit("system.power.source"),
        node("system.power.battery.draw", Shape::Read, &[Read], "W", Access::Shared, None, "Positive when discharging, negative when charging. Ambiguous mixed rates are omitted.").inherit("system.power.source"),
        node("system.power.battery.voltage", Shape::Read, &[Read], "V", Access::Shared, None, "Unique pack only at root.").inherit("system.power.source"),
        node("system.power.battery.temperature", Shape::Read, &[Read], "°C", Access::Shared, None, "Highest temperature with complete coverage. Identify partial observations separately.").inherit("system.power.source"),
        node("system.power.battery.cycles", Shape::Read, &[Read], "integer", Access::Shared, None, "Unique pack only at root.").inherit("system.power.source"),
        node("system.power.battery.runtime", Shape::Read, &[Read], "seconds", Access::Shared, None, "Estimated time to depletion, converted from minutes. No sum of individual durations.").inherit("system.power.source"),
        node("system.power.battery.time_to_full", Shape::Read, &[Read], "seconds", Access::Shared, None, "Estimated time to full charge. Require applicable flow.").inherit("system.power.source"),
        node("system.power.battery.critical", Shape::Read, &[Read], "bool", Access::Shared, None, "Preserve positive OS or pack evidence. A negative requires adequate coverage.").inherit("system.power.source"),
    ],
    monikers: &[
        moniker("battery", "system.power.battery"),
    ],
};

mod descriptors;
pub use descriptors::*;

/// Public policy evidence. Only native setting names and values are shared,
/// never account identifiers, environment variables or checkpoint contents.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PowerPolicyReport {
    #[serde(default)]
    pub evidence: Vec<ProviderEvidence>,
    pub provider: String,
    pub operation: String,
    pub checkpoint: bool,
    pub settings: std::collections::BTreeMap<String, String>,
    pub changes: Vec<PowerSettingChange>,
    pub warnings: Vec<String>,
    pub blockers: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PowerSettingChange {
    pub setting: String,
    pub from: String,
    pub to: String,
}

/// Component-level facts, separated from the overall transaction outcome.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderEvidence {
    pub provider: String,
    pub scope: String,
    pub observed: bool,
    pub warnings: Vec<String>,
    pub blockers: Vec<String>,
}
