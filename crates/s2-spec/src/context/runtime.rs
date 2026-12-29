//! Runtime resource contracts.
mod model;
pub use model::*;
mod operator;
pub use operator::*;

use crate::PolicyVerb::*;
use crate::catalog::*;

#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[
        ActionBinding::direct("system.service", "start", "system.service/k.start", TargetCardinality::KeyedItem),
        ActionBinding::selection("system.service.inventory", "start", "system.service/k.start", ExecutionStrategy::PerItemSequential,SelectionRequirement::FilterRequired,&["id"]),
        ActionBinding::direct("system.service", "stop", "system.service/k.stop", TargetCardinality::KeyedItem),
        ActionBinding::selection("system.service.inventory", "stop", "system.service/k.stop", ExecutionStrategy::PerItemSequential,SelectionRequirement::FilterRequired,&["id"]),
        ActionBinding::direct("system.service", "restart", "system.service/k.restart", TargetCardinality::KeyedItem),
        ActionBinding::selection("system.service.inventory", "restart", "system.service/k.restart", ExecutionStrategy::PerItemSequential,SelectionRequirement::FilterRequired,&["id"]),
        ActionBinding::direct("system.service", "enable", "system.service/k.enable", TargetCardinality::KeyedItem),
        ActionBinding::selection("system.service.inventory", "enable", "system.service/k.enable", ExecutionStrategy::PerItemSequential,SelectionRequirement::FilterRequired,&["id"]),
        ActionBinding::direct("system.service", "disable", "system.service/k.disable", TargetCardinality::KeyedItem),
        ActionBinding::selection("system.service.inventory", "disable", "system.service/k.disable", ExecutionStrategy::PerItemSequential,SelectionRequirement::FilterRequired,&["id"]),
        ActionBinding::direct("system.session", "lock", "system.session.lock", TargetCardinality::Singleton),
        ActionBinding::direct("system.substrate", "restart", "system.substrate.restart", TargetCardinality::Singleton),
    ],
    name: "runtime",
    nodes: &[
        node("system.process", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Current count. PID lifetime is bounded by the observation."),
        node("system.process.inventory", Shape::Inventory, &[Read], "ProcessRecord", Access::Shared, Some(crate::catalog::bind::<crate::ProcessRecord>()), "PID, parent, status and working set. Keep PID reuse visible.").with_fields(process_record_field).watch(WatchContract::new(WatchKind::Keyed)).columns(&["id","name","working_set_mb","private_mb","threads","memory_share","parent_pid"]),
        node("system.service", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Running and total counts. No implicit default service."),
        node("system.service.inventory", Shape::Inventory, &[Read], "ServiceRecord", Access::Shared, Some(crate::catalog::selectable!(crate::ServiceRecord, id => F_ID)), "Service IDs, state, configuration, exposure and dependency evidence.").with_fields(service_record_field).watch(WatchContract::new(WatchKind::Keyed)).columns(&["id","status","category","pid","working_set_mb","exposure","dependents_running","description"]),
        node("system.service/k.dependencies", Shape::Table, &[Read], "ServiceDependency", Access::Shared, Some(crate::catalog::bind::<crate::ServiceDependency>()), "Retain having dependencies. Direct dependency edges differ from the transitive impact returned by explain.").with_fields(service_dependency_field),
        node("system.service/k.start", Shape::Action, &[Run], "receipt", Access::Shared, None, "Explicit target."),
        node("system.service/k.stop", Shape::Action, &[Run], "receipt", Access::Shared, None, "Explicit target."),
        node("system.service/k.restart", Shape::Action, &[Run], "receipt", Access::Shared, None, "Restart with an impact plan and a convergence receipt."),
        node("system.service/k.enable", Shape::Action, &[Run], "receipt", Access::Shared, None, "Change startup configuration."),
        node("system.service/k.disable", Shape::Action, &[Run], "receipt", Access::Shared, None, "Change startup configuration."),
        node("system.session", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Interactive sessions, primary user, lock state, active count and start time.").native(),
        node("system.session.inventory", Shape::Inventory, &[Read], "SessionEntry", Access::Shared, Some(crate::catalog::bind::<crate::SessionEntry>()), "Key by session ID. Preserve seat, type and remote status.").inherit("system.session").watch(WatchContract::new(WatchKind::State)),
        node("system.session.uptime", Shape::Read, &[Read], "seconds", Access::Shared, None, "Primary session duration. Additional fields move to the summary.").native(),
        node("system.session.locked", Shape::Read, &[Read], "bool", Access::Private, None, "Primary session lock state.").inherit("system.session"),
        node("system.session.lock", Shape::Action, &[Run], "receipt", Access::Shared, None, "Active graphical session only. No inferred ability to lock arbitrary sessions.").native(),
        node("system.substrate", Shape::Root, &[Read], "object", Access::Shared, None, "Daemon version, process, start time, supervisor, elevation and restart capability. Protect user and path fields.").native(),
        node("system.substrate.uptime", Shape::Read, &[Read], "seconds", Access::Shared, None, "Current daemon lifetime. Other fields remain on the parent.").native(),
        node("system.substrate.restart", Shape::Action, &[Run], "receipt", Access::Shared, None, "Native supervisor and receipt semantics.").admin().native(),
    ],
    monikers: &[],
};

mod descriptors;
pub use descriptors::*;

fn service_record_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (
            false,
            "Short Win32 SCM service key (O(1) point lookup, e.g. EventLog, Dhcp, Spooler)",
        ),
        "display_name" => (false, "Human display title of the service"),
        "description" => (
            false,
            "Semantic explanation of what the service manages (from SCM + fallback synthesis)",
        ),
        "category" => (
            true,
            "Synthesized functional subsystem (network | security | storage | graphics_audio | desktop_shell | virtualization_containers | telemetry_update | hardware_driver | core_os | application)",
        ),
        "status" => (
            false,
            "Normalized runtime state (up | down | starting | stopping | paused)",
        ),
        "start_mode" => (
            false,
            "Configured boot policy (auto | delayed_auto | manual | disabled)",
        ),
        "autostart" => (
            true,
            "Synthesized true when start_mode is auto or delayed_auto",
        ),
        "service_kind" => (
            false,
            "Execution isolation model (own_process | shared_process | user_service | kernel_driver | fs_driver)",
        ),
        "pid" => (
            false,
            "Hosting OS process ID when running (links to `processes` id)",
        ),
        "can_stop" => (
            false,
            "True when the running service currently accepts stop/restart control codes",
        ),
        "exit_code" => (false, "Last Win32 exit status code (0 = clean)"),
        "exit_code_meaning" => (
            true,
            "Empty when exit_code=0; otherwise semantic Win32 error description",
        ),
        "crashed" => (
            true,
            "Synthesized true when an autostart service is down with a non-benign error exit code",
        ),
        "trigger_started" => (
            false,
            "True when configured with SCM start triggers (on-demand activation)",
        ),
        "recovery_action" => (
            false,
            "First-failure SCM recovery action (none | restart | run_command | reboot | unknown)",
        ),
        "depends_on_count" => (false, "Direct declared upstream service dependencies"),
        "dependents_running" => (
            false,
            "Transitive count of active downstream services impacted if stopped/restarted — matches preview blast_radius_count",
        ),
        "working_set_mb" => (
            false,
            "Resident physical RAM working set in MiB for the hosting service process",
        ),
        "listening_ports" => (
            false,
            "Count of active listening TCP/UDP sockets owned by this service's PID",
        ),
        "exposure" => (
            true,
            "Broadest network exposure scope across sockets owned by this service (none | loopback | lan | wildcard | public)",
        ),
        "binary_path" => (
            false,
            "Backing executable command line or driver image path",
        ),
        "account" => (
            false,
            "Security principal / logon account under which the service runs",
        ),
        "elevation_required" => (
            true,
            "Synthesized true when mutating this service requires admin elevation for current caller",
        ),
        _ => (false, "Service lifecycle attribute"),
    }
}

fn service_dependency_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (false, "Dependency edge identifier"),
        "service_id" => (
            false,
            "Dependent service id (`service` alias in where clauses)",
        ),
        "target_id" => (
            false,
            "Upstream required service or driver id (`target` alias in where clauses)",
        ),
        _ => (false, "Service dependency relation field"),
    }
}

fn process_record_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (false, "OS Process ID (PID, O(1) key)"),
        "parent_pid" => (false, "Parent Process ID (PPID)"),
        "name" => (false, "Executable image basename"),
        "status" => (false, "Execution status (running | system_idle)"),
        "working_set_mb" => (false, "Resident physical RAM working set in MiB"),
        "private_mb" => (false, "Committed private memory bytes in MiB"),
        "threads" => (false, "Active OS thread count"),
        "memory_share" => (
            true,
            "Synthesized fraction of total host DRAM held by this process (0.0..=1.0)",
        ),
        "exe_path" => (
            false,
            "Full filesystem path to executable image (when permitted by caller token)",
        ),
        _ => (false, "Process attribute"),
    }
}
