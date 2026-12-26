//! Power resource contracts.
mod operator;
pub use operator::*;
mod telemetry;
pub use telemetry::*;
mod projection;
pub use projection::*;

use crate::catalog::{Access, ContextModule, Shape, moniker, node};


#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    name: "power",
    nodes: &[
        node("system.power", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<Power>()), "Unified summary of status, plan, supply, sleep, battery and pending operations. Preserve a queryable projection."),
        node("system.power.source", Shape::Read, "enum", Access::Shared, None, "External, battery or mixed. Unknown when unresolved. Protect draining loads even when an adapter is online."),
        node("system.power.external.online", Shape::Read, "bool", Access::Shared, None, "External supply reported online. Keep physical connection separate if observable."),
        node("system.power.plan", Shape::Read, "string", Access::Shared, None, "Selected OS power plan."),
        node("system.power.governor", Shape::Read, "string", Access::Shared, None, "Report governor only when identifiable."),
        node("system.power.sleep.states", Shape::Read, "set", Access::Shared, None, "Advertised sleep modes with documented OS mapping."),
        node("system.power.sleep.supported", Shape::Read, "bool", Access::Shared, None, "OS support for suspend."),
        node("system.power.sleep.available", Shape::Read, "bool", Access::Shared, None, "Current suspend availability. Use readiness for inhibitor assessment."),
        node("system.power.hibernate.available", Shape::Read, "bool", Access::Shared, None, "Observation only. No new hibernate action."),
        node("system.power.inhibitors", Shape::Table, "PowerInhibitor", Access::Shared, Some(crate::catalog::bind::<crate::PowerInhibitor>()), "Scope, effect and holder class. Do not expose unfiltered application reasons."),
        node("system.power.history", Shape::Table, "PowerEvent", Access::Shared, Some(crate::catalog::bind::<crate::PowerEvent>()), "Ordered evidence of boots and endings. A missing record cannot establish a crash."),
        node("system.power.coverage", Shape::Table, "PowerCoverage", Access::Shared, Some(crate::catalog::bind::<crate::PowerCoverage>()), "Per-feature coverage view backed by the same evidence as details."),
        node("system.power.readiness", Shape::Root, "PowerReadiness", Access::Shared, Some(crate::catalog::bind::<crate::PowerReadiness>()), "Retain sleep, wake, workload, history and evidence columns as a queryable summary."),
        node("system.power.reboot_required", Shape::Read, "bool", Access::Shared, None, "Scalar. Reasons move to the adjacent property and details."),
        node("system.power.reboot_reasons", Shape::Read, "string list", Access::Shared, None, "Known reasons, with observed coverage."),
        node("system.power.pending", Shape::Read, "PendingPowerAction", Access::Shared, None, "The scheduled transition, origin and timing."),
        node("system.power.wake_on_lan", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Readiness and qualifying interface count."),
        node("system.power.wake_on_lan.inventory", Shape::Inventory, "WolNicInfo", Access::Shared, Some(crate::catalog::bind::<crate::WolNicInfo>()), "Key by interface within this host. Protect addressing details."),
        node("system.power.wake_on_lan.cache", Shape::Table, "WolCacheEntry", Access::Shared, Some(crate::catalog::bind::<crate::WolCacheEntry>()), "Last-seen targets, age and origin. Never authority for peer trust."),
        node("system.power.reboot", Shape::Action, "receipt", Access::Shared, None, "Schedule a host reboot. Preserve delay and cancellation."),
        node("system.power.shutdown", Shape::Action, "receipt", Access::Shared, None, "Schedule shutdown."),
        node("system.power.suspend", Shape::Action, "receipt", Access::Shared, None, "Suspend action. sleep is the proposed observation branch."),
        node("system.power.cancel", Shape::Action, "receipt", Access::Shared, None, "Cancel a pending power action."),
        node("system.power.wake", Shape::Action, "receipt", Access::Shared, None, "Send a Wake-on-LAN packet to an explicit or resolved target."),
        node("system.thermal", Shape::Root, "object", Access::Shared, None, "Temperature coverage and pressure summary across CPU, GPU and zones."),
        node("system.thermal.readings", Shape::Table, "ThermalReading", Access::Shared, Some(crate::catalog::bind::<crate::ThermalReading>()), "Temperature, limits, headroom, throttling and component. Sensor labels need not be unique."),
        node("system.thermal.pressure", Shape::Read, "enum", Access::Shared, None, "Project the same assessment used by readiness and suitability."),
        node("system.power.battery", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<Battery>()), "Summary with inventory coverage, including hosts with no readable packs."),
        node("system.power.battery.inventory", Shape::Inventory, "BatteryReading", Access::Shared, Some(crate::catalog::bind::<Battery>()), "Observed system packs only. Exclude peripheral batteries and UPS devices. Use opaque IDs scoped to the observation."),
        node("system.power.battery.supported", Shape::Read, "bool", Access::Shared, None, "Hardware capability with independent evidence."),
        node("system.power.battery.present", Shape::Read, "bool", Access::Shared, None, "Any confirmed pack establishes presence. Absence requires a current complete negative."),
        node("system.power.battery.count", Shape::Read, "integer", Access::Shared, None, "Confirmed installed total. Observed lower bounds belong in details."),
        node("system.power.battery.state", Shape::Read, "enum", Access::Shared, None, "Charging, discharging, full, idle or mixed. Unknown when evidence is insufficient."),
        node("system.power.battery.charge", Shape::Read, "percent", Access::Shared, None, "Aggregate usable energy divided by current full energy × 100."),
        node("system.power.battery.capacity", Shape::Read, "Wh", Access::Shared, None, "Usable capacity at full charge, summed over a complete set."),
        node("system.power.battery.design_capacity", Shape::Read, "Wh", Access::Shared, None, "Rated design capacity. Sum compatible packs."),
        node("system.power.battery.energy", Shape::Read, "Wh", Access::Shared, None, "Energy currently stored. Sum compatible packs."),
        node("system.power.battery.health", Shape::Read, "percent", Access::Shared, None, "Total full divided by total design capacity × 100."),
        node("system.power.battery.draw", Shape::Read, "W", Access::Shared, None, "Positive when discharging, negative when charging. Ambiguous mixed rates are omitted."),
        node("system.power.battery.voltage", Shape::Read, "V", Access::Shared, None, "Unique pack only at root."),
        node("system.power.battery.temperature", Shape::Read, "°C", Access::Shared, None, "Highest temperature with complete coverage. Identify partial observations separately."),
        node("system.power.battery.cycles", Shape::Read, "integer", Access::Shared, None, "Unique pack only at root."),
        node("system.power.battery.runtime", Shape::Read, "seconds", Access::Shared, None, "Estimated time to depletion, converted from minutes. No sum of individual durations."),
        node("system.power.battery.time_to_full", Shape::Read, "seconds", Access::Shared, None, "Estimated time to full charge. Require applicable flow."),
        node("system.power.battery.critical", Shape::Read, "bool", Access::Shared, None, "Preserve positive OS or pack evidence. A negative requires adequate coverage."),
    ],
    monikers: &[
        moniker("battery", "system.power.battery"),
    ],
};

mod descriptors;
pub use descriptors::*;
