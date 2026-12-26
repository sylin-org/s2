//! Storage resource contracts.
mod model;
pub use model::*;

use crate::catalog::{Access, ContextModule, Shape, node};

#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    name: "storage",
    nodes: &[
        node("system.storage", Shape::Root, "object", Access::Shared, None, "Volume totals with existing deduplication. Physical drive count is a separate fact."),
        node("system.storage.volume", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Mounted volume coverage."),
        node("system.storage.volume.inventory", Shape::Inventory, "StorageVolume", Access::Shared, Some(crate::catalog::bind::<crate::StorageVolume>()), "Volume ID, filesystem, capacity, snapshot capability and provenance.").with_fields(storage_volume_field).keyed_watch(),
        node("system.storage.drive.health", Shape::Table, "DiagnosticReading", Access::Shared, Some(crate::catalog::bind::<crate::DiagnosticReading>()), "Only observed drive-health facts. Never invent drive identities from volume labels."),
    ],
    monikers: &[],
};

fn storage_volume_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (false, "Normalized volume identifier (e.g. 'c', 'e')"),
        "mount" => (false, "Root mount path (e.g. 'C:\\')"),
        "label" => (false, "Filesystem volume label"),
        "filesystem" => (false, "Filesystem type (NTFS, ReFS, FAT32, exFAT)"),
        "bus" => (
            false,
            "Physical storage bus (nvme, sata, usb, raid, virtual_bus)",
        ),
        "removable" => (false, "True for hot-pluggable / removable media"),
        "readonly" => (false, "True when mounted read-only or write-protected"),
        "vss_capable" => (
            true,
            "Synthesized capability facet: supports Windows Volume Shadow Copy",
        ),
        "total_mb" => (false, "Total volume capacity in MiB"),
        "used_mb" => (true, "Synthesized used capacity in MiB"),
        "available_mb" => (false, "Caller-allocatable free space in MiB"),
        "usage_ratio" => (true, "Synthesized capacity ratio (0.0..=1.0)"),
        "pressure" => (
            true,
            "Synthesized capacity pressure (ok | elevated | high | critical)",
        ),
        _ => (false, "Storage volume attribute"),
    }
}
