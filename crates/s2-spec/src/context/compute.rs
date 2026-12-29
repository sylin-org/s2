//! Compute resource contracts.
mod model;
pub use model::*;
mod projection;
pub use projection::*;

use crate::PolicyVerb::*;
use crate::catalog::*;

#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[],
    name: "compute",
    nodes: &[
        node("system.compute.cpu", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<Cpu>()), "Brand, physical cores, logical CPUs and measured utilization."),
        node("system.compute.cpu.usage", Shape::Read, &[Read], "ratio", Access::Shared, None, "Host sample. Keep the observing interval in details."),
        node("system.compute.gpu", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Count and primary identity when known. Keep heterogeneous device budgets separate."),
        node("system.compute.gpu.inventory", Shape::Inventory, &[Read], "DeviceRecord", Access::Shared, Some(crate::catalog::bind::<crate::DeviceRecord>()), "Typed subset keyed by device ID. Do not assume a stable join to a memory pool.").with_fields(super::device::device_record_field),
        node("system.compute.memory", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Report DRAM and VRAM separately, with evidence for each."),
        node("system.compute.memory.inventory", Shape::Inventory, &[Read], "MemoryPool", Access::Shared, Some(crate::catalog::bind::<crate::MemoryPool>()), "Per pool. Preserve DRAM vs VRAM, measurement kind, capacity-only and OS budget semantics.").with_fields(memory_pool_field).watch(WatchContract::new(WatchKind::Keyed)).columns(&["id","medium","adapter","used_mb","available_mb","total_mb","usage_ratio","pressure"]),
        node("system.compute.gpu.acceleration", Shape::Table, &[Read], "DiagnosticReading", Access::Shared, Some(crate::catalog::bind::<crate::DiagnosticReading>()), "Driver-advertised profiles. Availability of a profile alone cannot prove an encoder works."),
    ],
    monikers: &[
        moniker("cpu", "system.compute.cpu"),
        moniker("gpu", "system.compute.gpu"),
        moniker("memory", "system.compute.memory"),
    ],
};

fn memory_pool_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (
            false,
            "Stable pool key (dram-system, commit-system, vram-gpu-0, shared-gpu-0)",
        ),
        "name" => (false, "Human-readable memory pool & hardware adapter label"),
        "medium" => (
            false,
            "Physical/logical backing class: dram, vram (dedicated GPU), shared_gpu, or commit",
        ),
        "adapter" => (false, "Backing controller ('system' or DXGI GPU name)"),
        "total_mb" => (false, "Capacity, OS budget or accounting reference in MiB"),
        "used_mb" => (
            false,
            "Usage in MiB. For accounting_only this is committed virtual memory and can exceed total_mb",
        ),
        "available_mb" => (
            false,
            "Allocatable headroom in MiB (`0` when `!available_measured` — never fabricated)",
        ),
        "reported_free_mb" => (
            false,
            "Directly reported free memory in MiB when native backend exposes it (e.g. `nvidia-smi` `memory.free`)",
        ),
        "reserved_mb" => (
            false,
            "Driver or firmware reserved memory in MiB when distinguishable (`total - used - free`)",
        ),
        "os_budget_mb" => (
            false,
            "OS allocation budget in MiB when reported (e.g. DXGI `Budget`)",
        ),
        "measurement_kind" => (
            false,
            "Measurement scope (`direct_free` | `computed_from_usage` | `os_budget` | `capacity_only` | `accounting_only`)",
        ),
        "measurement_source" => (
            false,
            "Native telemetry source identifier (e.g. `linux:nvidia-smi`, `linux:drm_sysfs`, `win32:pdh_gpu_adapter_memory`)",
        ),
        "available_measured" => (
            true,
            "True when the source supports an allocatable headroom estimate",
        ),
        "usage_ratio" => (
            true,
            "Synthesized utilization ratio (0.0..=1.0; `0.0` when `!available_measured`)",
        ),
        "pressure" => (
            true,
            "Synthesized pressure band (ok | elevated | high | critical)",
        ),
        "dedicated" => (
            true,
            "Synthesized true for physical DRAM and discrete GPU VRAM",
        ),
        _ => (false, "Memory pool attribute"),
    }
}
