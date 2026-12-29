//! Packages resource contracts.
mod model;
pub use model::*;

use crate::PolicyVerb::*;
use crate::catalog::*;
const PACKAGE_SUGGESTION_INSTALL_PARAMS: &[StaticParam] = &[StaticParam {
    name: "ids",
    value_type: ParamType::String,
    required: true,
    default: None,
    description: "One or more explicit suggestion IDs.",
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
const UPDATE_INSTALL_PARAMS: &[StaticParam] = &[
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
    bindings: &[
        ActionBinding::selection("system.package.updates", "install", "system.package.updates.install", ExecutionStrategy::SingleTransaction,SelectionRequirement::FilterOptional,&["manager","name","arch","origin"]),
        ActionBinding::direct("system.package.suggestion", "install", "system.package.suggestion.install", TargetCardinality::Singleton),
        ActionBinding::selection("system.package.suggestion.inventory", "install", "system.package.suggestion.install", ExecutionStrategy::SingleTransaction,SelectionRequirement::FilterRequired,&["id"]),
        ActionBinding::direct("system.package", "refresh", "system.package.refresh", TargetCardinality::Singleton),
        ActionBinding::direct("system.package", "upgrade", "system.package.upgrade", TargetCardinality::Singleton),
        ActionBinding::direct("system.package", "install", "system.package.install", TargetCardinality::Singleton),
        ActionBinding::direct("system.package", "remove", "system.package.remove", TargetCardinality::Singleton),
        ActionBinding::direct("system.update", "check", "system.update.check", TargetCardinality::Singleton),
        ActionBinding::direct("system.update", "install", "system.update.install", TargetCardinality::Singleton),
    ],
    name: "packages",
    nodes: &[
        node("system.package", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Installed package summary by provider and coverage.").inherit("system.package.inventory"),
        node("system.package.inventory", Shape::Inventory, &[Read], "PackageRecord", Access::Shared, Some(crate::catalog::bind::<crate::PackageRecord>()), "Use an unambiguous host-scoped ID across managers, architectures and origins.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.package.updates", Shape::Table, &[Read], "PackageRecord", Access::Shared, Some(crate::catalog::selectable!(crate::PackageRecord, manager => F_MANAGER, name => F_NAME, arch => F_ARCH, origin => F_ORIGIN)), "Pending package versions. A check never initiates an upgrade.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.package.updates.install", Shape::Action,&[Run],"receipt",Access::Shared,None,"Install only selected package candidates where exact scope is supported.").admin().native(),
        node("system.package.manager", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Provider capabilities and active selection, where known.").inherit("system.package.manager.inventory").key("name"),
        node("system.package.manager.inventory", Shape::Inventory, &[Read], "PackageManagerInfo", Access::Shared, Some(crate::catalog::bind::<crate::PackageManagerInfo>()), "Detected managers keyed by provider name, with supported operations.").native().watch(WatchContract::new(WatchKind::State)).key("name"),
        node("system.package.suggestion", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Optional enhancements relevant to the current machine.").inherit("system.package.suggestion.inventory"),
        node("system.package.suggestion.inventory", Shape::Inventory, &[Read], "PackageSuggestion", Access::Shared, Some(crate::catalog::selectable!(crate::PackageSuggestion, id => F_ID)), "Feature IDs with evidence, benefit, provider and installability.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.package.suggestion.install", Shape::Action, &[Run], "receipt", Access::Shared, None, "Resolve feature IDs again on the target. Supply explicit feature IDs.").params(PACKAGE_SUGGESTION_INSTALL_PARAMS).ops(&[OperationSpec::on_path("install",Run,"Use plan to preview or do to execute.").admin().params(PACKAGE_SUGGESTION_INSTALL_PARAMS)]).native(),
        node("system.package.refresh", Shape::Action, &[Run], "receipt", Access::Shared, None, "Refresh metadata.").ops(&[OperationSpec::on_path("refresh",Run,"Use plan to preview or do to execute.").admin()]).native(),
        node("system.package.upgrade", Shape::Action, &[Run], "receipt", Access::Shared, None, "Upgrade packages through the host provider.").ops(&[OperationSpec::on_path("upgrade",Run,"Use plan to preview or do to execute.").admin()]).native(),
        node("system.package.install", Shape::Action, &[Run], "receipt", Access::Shared, None, "Named package through native manager.").params(PACKAGE_INSTALL_PARAMS).ops(&[OperationSpec::on_path("install",Run,"Use plan to preview or do to execute.").admin().params(PACKAGE_INSTALL_PARAMS)]).native(),
        node("system.package.remove", Shape::Action, &[Run], "receipt", Access::Shared, None, "Remove named package with native safeguards.").params(PACKAGE_REMOVE_PARAMS).ops(&[OperationSpec::on_path("remove",Run,"Use plan to preview or do to execute.").admin().params(PACKAGE_REMOVE_PARAMS)]).native(),
        node("system.update", Shape::Root, &[Read], "SystemUpdateStatus", Access::Shared, None, "Whole-system status, tracks, software, security, firmware, reboot evidence and active job.").native().watch(WatchContract::new(WatchKind::State)),
        node("system.update.check", Shape::Action, &[Run], "receipt", Access::Shared, None, "Explicit check, including firmware where supported.").native(),
        node("system.update.install", Shape::Action, &[Run], "receipt", Access::Shared, None, "Start an asynchronous scoped job. Preserve scope and reboot options and job receipts.").params(UPDATE_INSTALL_PARAMS).ops(&[OperationSpec::on_path("install",Run,"Use plan to preview or do to execute.").admin().params(UPDATE_INSTALL_PARAMS)]).native(),
    ],
    monikers: &[moniker("suggestions","system.package.suggestion.inventory"),moniker("updates","system.package.updates")],
};

mod descriptors;
pub use descriptors::*;
