//! Meta resource contracts.
mod model;
pub use model::*;
mod capabilities;
pub use capabilities::*;
mod conditions;
pub use conditions::*;
mod projection;
pub use projection::*;

use crate::PolicyVerb::*;
use crate::catalog::*;

#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[],
    name: "meta",
    nodes: &[
        node("system.capability", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Catalog revision and coverage for this caller.").key("namespace"),
        node("system.capability.inventory", Shape::Inventory, &[Read], "NamespaceCapabilityRow", Access::Shared, Some(crate::catalog::bind::<crate::NamespaceCapabilityRow>()), "Key by canonical namespace. Distinguish implementation, hardware, session, permission and setup.").with_fields(namespace_capability_row_field).watch(WatchContract::new(WatchKind::Keyed)).columns(&["namespace","monikers","kind","access","status","exposure","value_type","backend","summary"]).key("namespace"),
        node("system.capability.transitions", Shape::Stream, &[Stream], "CapabilityTransition", Access::Shared, Some(crate::catalog::bind::<crate::CapabilityTransition>()), "Watch changes in authorized resource evidence, setup, power and condition states. One baseline per subscription.").watch(WatchContract::new(WatchKind::Events).every(10000)),
        node("system.condition", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Counts by assessed severity and evidence coverage.").inherit("system.condition.inventory"),
        node("system.condition.inventory", Shape::Inventory, &[Read], "Condition", Access::Shared, Some(crate::catalog::bind::<crate::Condition>()), "Key by stable condition ID. condition[thermal.pressure] selects one row.").watch(WatchContract::new(WatchKind::State).every(5000)).columns(&["id","state","severity","confidence","evidence"]),
        node("system.metric", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Coverage of available metric families."),
        node("system.metric.inventory", Shape::Inventory, &[Read], "MetricSample", Access::Shared, Some(crate::catalog::bind::<crate::MetricSample>()), "Key by metric ID, e.g. metric[cpu.total]. Keep unit, utilization ratio and pressure.").with_fields(metric_sample_field).watch(WatchContract::new(WatchKind::Keyed)).columns(&["id","subsystem","utilization_ratio","pressure","current_value","capacity_value","unit","detail"]),
        node("system.diagnostics", Shape::Table, &[Read], "DiagnosticReading", Access::Shared, Some(crate::catalog::bind::<crate::DiagnosticReading>()), "Combined diagnostic view over observed sensors, drive health, energy and video profiles. No implied key.").watch(WatchContract::new(WatchKind::State)),
        node("system.events", Shape::Stream, &[Stream], "stream<SystemEventRecord>", Access::Shared, Some(crate::catalog::bind::<crate::SystemEventRecord>()), "Authorized OS changes. Category, target and event are data. No watch side effect on a host read.").native().watch(WatchContract::new(WatchKind::Events).every(1000)),
    ],
    monikers: &[],
};

mod descriptors;
pub use descriptors::*;

fn namespace_capability_row_field(name: &str) -> (bool, &'static str) {
    match name {
        "namespace" => (
            false,
            "Canonical dot-separated `system.*` namespace path (O(1) key)",
        ),
        "monikers" => (
            false,
            "Comma-joined authorized short monikers (e.g. `audio`, `clock,time`, `clipboard,clip`)",
        ),
        "kind" => (
            false,
            "Node kind (`subtree` | `property` | `collection` | `action` | `stream`)",
        ),
        "access" => (false, "Access mode (`ro` | `rw` | `exec`)"),
        "sensitivity" => (
            false,
            "Security sensitivity tier (`public` | `control` | `privileged` | `secret`)",
        ),
        "exposure" => (
            false,
            "Effective 4-ring policy exposure summary (e.g. `r:mesh w:local`, `stream:mesh`)",
        ),
        "status" => (
            true,
            "Reconciled availability (`available` | `permission_denied` | `session_unavailable` | `hardware_absent` | `unsupported`)",
        ),
        "implemented" => (
            true,
            "True when the host OS adapter implements this capability",
        ),
        "has_gap" => (
            false,
            "An identified boundary or evidence gap. False does not certify an untested provider.",
        ),
        "gap" => (
            true,
            "Stable explanation code for this caller and observation.",
        ),
        "explanation" => (
            true,
            "What the available evidence establishes and what remains unknown.",
        ),
        "remediation" => (true, "Optional operator guidance. Never executable input."),
        "suggestion_ids" => (
            true,
            "Matching optional feature IDs on this host, comma separated. Check package.suggestion.inventory before acting.",
        ),
        "basis" => (
            true,
            "Evidence for this signal. Declared means registration only.",
        ),
        "confidence" => (
            true,
            "Confidence in this observation, independent of caller access.",
        ),
        "evidence_source" => (true, "Origin of evidence, without raw device identifiers."),
        "observed_at_ms" => (
            true,
            "When the evidence was collected in Unix milliseconds.",
        ),
        "last_known" => (true, "Prior evidence state, never asserted as current."),
        "last_known_at_ms" => (true, "Timestamp of prior evidence in Unix milliseconds."),
        "last_known_source" => (true, "Source of the previous observation."),
        "hardware_present" => (
            true,
            "Current hardware presence where explicitly established, otherwise null.",
        ),
        "session_available" => (
            true,
            "True when a compatible user/desktop/audio session is active",
        ),
        "caller_permitted" => (
            true,
            "True when current capability policy permits this caller to access the namespace",
        ),
        "setup_item_id" => (
            true,
            "Optional linked `s2 setup plan` item ID that can satisfy missing prerequisites (never auto-applied)",
        ),
        "unavailable_reason" => (true, "Concise reason when `status != available`"),
        "value_type" => (false, "Human-readable value or parameter type signature"),
        "backend" => (false, "Resolved OS backend handle backing this capability"),
        "summary" => (false, "Concise semantic description of the capability"),
        "elevation_required" => (
            false,
            "True when mutating or invoking this capability requires elevated privileges",
        ),
        "example" => (false, "Canonical CLI usage example"),
        _ => (false, "Capability namespace attribute"),
    }
}

fn metric_sample_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (
            false,
            "Signal identifier (cpu.total, memory.dram, memory.commit, gpu.vram, storage.peak)",
        ),
        "subsystem" => (false, "Subsystem category (compute, memory, gpu, storage)"),
        "utilization_ratio" => (
            true,
            "Normalized instantaneous utilization/saturation (0.0..=1.0)",
        ),
        "pressure" => (
            true,
            "Synthesized saturation band (ok | elevated | high | critical)",
        ),
        "current_value" => (false, "Current measured usage value"),
        "capacity_value" => (false, "Total subsystem capacity"),
        "unit" => (false, "Measurement unit (ratio, MiB, GiB, count)"),
        "detail" => (false, "Human-readable telemetry summary"),
        _ => (false, "Signal attribute"),
    }
}
