//! Device resource contracts.
mod model;
pub use model::*;

use crate::PolicyVerb::*;
use crate::catalog::*;

#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[],
    name: "device",
    nodes: &[
        node("system.device", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Hardware discovery summary by class and coverage."),
        node("system.device.inventory", Shape::Inventory, &[Read], "DeviceRecord", Access::Shared, Some(crate::catalog::bind::<crate::DeviceRecord>()), "Hardware topology including bus, ports, parent, binding state, driver service and observed exports.").with_fields(device_record_field).watch(WatchContract::new(WatchKind::Keyed)).columns(&["id","class","name","binding","port.connector","link_detail","bus.bottlenecked","parent_id","export_target","driver_service"]),
        node("system.device/k.exports", Shape::Table, &[Read], "DeviceExport", Access::Shared, Some(crate::catalog::bind::<crate::DeviceExport>()), "Preserve existential having exports and target references.").with_fields(device_export_field),
    ],
    monikers: &[],
};

pub(super) fn device_record_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (false, "Compact stable device identifier"),
        "parent_id" => (
            false,
            "Parent hardware node id in the `devices` topology tree",
        ),
        "name" => (false, "Friendly hardware device name from SetupAPI / DXGI"),
        "class" => (
            false,
            "Normalized hardware class (gpu, storage, net, usb, display, audio, input, bluetooth, system)",
        ),
        "vendor" => (false, "Hardware manufacturer / vendor"),
        "binding" => (
            true,
            "Synthesized driver state (bound | degraded | unbound) from Win32 ConfigManager",
        ),
        "problem_code" => (
            false,
            "Win32 CM_PROB_* code (0 = healthy, 22 = disabled and unbound, other non-zero = fault)",
        ),
        "problem_reason" => (
            true,
            "Synthesized human-readable Win32 CM_PROB_* problem explanation",
        ),
        "port.connector" => (
            true,
            "Synthesized physical geometry (pcie | m2_nvme | usb_c | usb_a | sata | display_out | wireless | internal)",
        ),
        "bus.family" => (false, "Underlying transport bus family"),
        "bus.speed_mbps" => (
            false,
            "Current negotiated link speed in Mbps (when observable)",
        ),
        "bus.max_mbps" => (
            false,
            "Advertised link ceiling in Mbps, constrained by known port and wiring limits when available",
        ),
        "bus.bottlenecked" => (
            true,
            "Confirmed link shortfall. False also covers missing evidence or power-managed links without load",
        ),
        "link_detail" => (
            false,
            "Human-readable negotiated vs rated link physics (e.g. PCIe Gen4 x16, 1000 / 2500 Mbps, USB 2.0 (480 / 5000 Mbps))",
        ),
        "vram_mb" => (
            false,
            "Dedicated GPU VRAM in MiB (correlated from DXGI for class=gpu)",
        ),
        "driver_service" => (false, "Backing kernel/user service id in `services` domain"),
        "driver_version" => (false, "Installed driver version string from SetupAPI/PnP"),
        "driver_date" => (false, "Installed driver release date"),
        "export_target" => (
            false,
            "Cross-domain exported resource handle (e.g. memory/vram-gpu-0, storage/c)",
        ),
        "native_instance_id" => (
            false,
            "Native Windows PnP Device Instance Path for `inspect --native`",
        ),
        _ => (false, "Device topology attribute"),
    }
}

fn device_export_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (false, "Export edge identifier"),
        "device_id" => (false, "Parent device id"),
        "domain" => (
            false,
            "Exported target S² domain (memory, storage, sockets)",
        ),
        "target_id" => (false, "Target entity id in the exported domain"),
        _ => (false, "Export relation field"),
    }
}
