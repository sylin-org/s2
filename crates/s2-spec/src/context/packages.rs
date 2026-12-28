//! Packages resource contracts.
mod model;
pub use model::*;

use crate::PolicyVerb::*;
use crate::catalog::*;
const PACKAGE_SUGGESTION_INSTALL_PARAMS: &[StaticParam] = &[StaticParam {
    name: "ids",
    value_type: ParamType::String,
    required: false,
    default: None,
    description: "Space-separated suggestion IDs. Omit to select all eligible suggestions.",
}];
const PACKAGE_INSTALL_PARAMS: &[StaticParam] = &[StaticParam {
    name: "package",
    value_type: ParamType::String,
    required: true,
    default: None,
    description: "Package name to install or remove (validated against shell metacharacters).",
}];
const PACKAGE_REMOVE_PARAMS: &[StaticParam] = &[StaticParam {
    name: "package",
    value_type: ParamType::String,
    required: true,
    default: None,
    description: "Package name to install or remove (validated against shell metacharacters).",
}];
const UPDATE_APPLY_PARAMS: &[StaticParam] = &[
    StaticParam {
        name: "scope",
        value_type: ParamType::String,
        required: false,
        default: Some("all"),
        description: "Update scope: `all`, `software`, `security`, or `firmware`.",
    },
    StaticParam {
        name: "reboot",
        value_type: ParamType::String,
        required: false,
        default: Some("never"),
        description: "Post-update reboot policy: `never` (default; flags `reboot_required`) or `if_needed`.",
    },
];
#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    name: "packages",
    nodes: &[
        node("system.package", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Installed package summary by provider and coverage.").inherit("system.package.inventory"),
        node("system.package.inventory", Shape::Inventory, &[Read], "PackageRecord", Access::Shared, Some(crate::catalog::bind::<crate::PackageRecord>()), "Use an unambiguous host-scoped ID across managers, architectures and origins.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.package.updates", Shape::Table, &[Read], "PackageRecord", Access::Shared, Some(crate::catalog::bind::<crate::PackageRecord>()), "Pending package versions. A check never initiates an upgrade.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.package.manager", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Provider capabilities and active selection, where known.").inherit("system.package.manager.inventory").key("name"),
        node("system.package.manager.inventory", Shape::Inventory, &[Read], "PackageManagerInfo", Access::Shared, Some(crate::catalog::bind::<crate::PackageManagerInfo>()), "Detected managers keyed by provider name, with supported operations.").native().watch(WatchContract::new(WatchKind::State)).key("name"),
        node("system.package.suggestion", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Optional enhancements relevant to the current machine.").inherit("system.package.suggestion.inventory"),
        node("system.package.suggestion.inventory", Shape::Inventory, &[Read], "PackageSuggestion", Access::Shared, Some(crate::catalog::bind::<crate::PackageSuggestion>()), "Feature IDs with evidence, benefit, provider and installability.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.package.suggestion.install", Shape::Action, &[Run], "receipt", Access::Shared, None, "Resolve feature IDs again on the target. Preserve the explicit action's all-installable behavior when no IDs are supplied.").params(PACKAGE_SUGGESTION_INSTALL_PARAMS).ops(&[OperationSpec::new("install",Run,"Execute the transaction or preview with --dry-run.").admin().params(PACKAGE_SUGGESTION_INSTALL_PARAMS)]).native(),
        node("system.package.refresh", Shape::Action, &[Run], "receipt", Access::Shared, None, "Refresh metadata.").ops(&[OperationSpec::new("refresh",Run,"Execute the transaction or preview with --dry-run.").admin()]).native(),
        node("system.package.upgrade", Shape::Action, &[Run], "receipt", Access::Shared, None, "Upgrade packages through the host provider.").ops(&[OperationSpec::new("upgrade",Run,"Execute the transaction or preview with --dry-run.").admin()]).native(),
        node("system.package.install", Shape::Action, &[Run], "receipt", Access::Shared, None, "Named package through native manager.").params(PACKAGE_INSTALL_PARAMS).ops(&[OperationSpec::new("install",Run,"Execute the transaction or preview with --dry-run.").admin().params(PACKAGE_INSTALL_PARAMS)]).native(),
        node("system.package.remove", Shape::Action, &[Run], "receipt", Access::Shared, None, "Remove named package with native safeguards.").params(PACKAGE_REMOVE_PARAMS).ops(&[OperationSpec::new("remove",Run,"Execute the transaction or preview with --dry-run.").admin().params(PACKAGE_REMOVE_PARAMS)]).native(),
        node("system.update", Shape::Root, &[Read], "SystemUpdateStatus", Access::Shared, None, "Whole-system status, tracks, software, security, firmware, reboot evidence and active job.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.update.check", Shape::Action, &[Run], "receipt", Access::Shared, None, "Explicit check, including firmware where supported.").native(),
        node("system.update.apply", Shape::Action, &[Run], "receipt", Access::Shared, None, "Start an asynchronous scoped job. Preserve scope and reboot options and job receipts.").params(UPDATE_APPLY_PARAMS).ops(&[OperationSpec::new("apply",Run,"Execute the transaction or preview with --dry-run.").admin().params(UPDATE_APPLY_PARAMS)]).native(),
    ],
    monikers: &[],
};

mod descriptors;
pub use descriptors::*;
