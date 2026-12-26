//! Packages resource contracts.
mod model;
pub use model::*;

use crate::catalog::{Access, ContextModule, Shape, node};


#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    name: "packages",
    nodes: &[
        node("system.package", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Installed package summary by provider and coverage."),
        node("system.package.inventory", Shape::Inventory, "PackageRecord", Access::Shared, Some(crate::catalog::bind::<crate::PackageRecord>()), "Use an unambiguous host-scoped ID across managers, architectures and origins."),
        node("system.package.updates", Shape::Table, "PackageRecord", Access::Shared, Some(crate::catalog::bind::<crate::PackageRecord>()), "Pending package versions. A check never initiates an upgrade."),
        node("system.package.manager", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Provider capabilities and active selection, where known."),
        node("system.package.manager.inventory", Shape::Inventory, "PackageManagerInfo", Access::Shared, Some(crate::catalog::bind::<crate::PackageManagerInfo>()), "Detected managers keyed by provider name, with supported operations."),
        node("system.package.suggestion", Shape::Root, "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Optional enhancements relevant to the current machine."),
        node("system.package.suggestion.inventory", Shape::Inventory, "PackageSuggestion", Access::Shared, Some(crate::catalog::bind::<crate::PackageSuggestion>()), "Feature IDs with evidence, benefit, provider and installability."),
        node("system.package.suggestion.install", Shape::Action, "receipt", Access::Shared, None, "Resolve feature IDs again on the target. Preserve the explicit action's all-installable behavior when no IDs are supplied."),
        node("system.package.refresh", Shape::Action, "receipt", Access::Shared, None, "Refresh metadata."),
        node("system.package.upgrade", Shape::Action, "receipt", Access::Shared, None, "Upgrade packages through the host provider."),
        node("system.package.install", Shape::Action, "receipt", Access::Shared, None, "Named package through native manager."),
        node("system.package.remove", Shape::Action, "receipt", Access::Shared, None, "Remove named package with native safeguards."),
        node("system.update", Shape::Root, "SystemUpdateStatus", Access::Shared, None, "Whole-system status, tracks, software, security, firmware, reboot evidence and active job."),
        node("system.update.check", Shape::Action, "receipt", Access::Shared, None, "Explicit check, including firmware where supported."),
        node("system.update.apply", Shape::Action, "receipt", Access::Shared, None, "Start an asynchronous scoped job. Preserve scope and reboot options and job receipts."),
    ],
    monikers: &[],
};

mod descriptors;
pub use descriptors::*;
