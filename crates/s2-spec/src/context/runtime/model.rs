use crate::{DependencyRelation, round_ratio};
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
// ============================================================================
// 4. SERVICES (Archetype: Lifecycle Entities — Semantic Descriptions & Categories)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceStatus {
    up,
    down,
    starting,
    stopping,
    paused,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceStartMode {
    auto,
    delayed_auto,
    manual,
    disabled,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceKind {
    own_process,
    shared_process,
    user_service,
    kernel_driver,
    fs_driver,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceCategory {
    network,
    security,
    storage,
    graphics_audio,
    desktop_shell,
    virtualization_containers,
    telemetry_update,
    hardware_driver,
    core_os,
    application,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceRecoveryAction {
    none,
    restart,
    run_command,
    reboot,
    unknown,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceExposure {
    none,
    loopback,
    lan,
    wildcard,
    public,
}

/// Companion relation rows powering `services having dependencies where ...`.
/// Represents a directed SCM dependency edge: `service_id` depends on `target_id`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceDependency {
    pub id: String,
    pub service_id: String,
    pub target_id: String,
    #[serde(default)]
    pub relation: DependencyRelation,
}

#[derive(Clone, Debug)]
pub struct RawServiceAtom {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub status: ServiceStatus,
    pub start_mode: ServiceStartMode,
    pub service_kind: ServiceKind,
    pub pid: Option<u64>,
    pub can_stop: bool,
    pub exit_code: u32,
    pub exit_code_meaning: String,
    pub trigger_started: bool,
    pub recovery_action: ServiceRecoveryAction,
    pub depends_on_count: u32,
    pub dependents_running: u32,
    pub working_set_mb: u64,
    pub listening_ports: u32,
    pub exposure: ServiceExposure,
    pub binary_path: String,
    pub account: String,
    pub caller_elevated: bool,
}

#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceRecord {
    pub id: String,
    pub display_name: String,
    /// Human- and agent-readable semantic explanation of what this service manages.
    pub description: String,
    /// Synthetic Stage-2 functional subsystem classification.
    pub category: ServiceCategory,
    pub status: ServiceStatus,
    pub start_mode: ServiceStartMode,
    /// Synthetic Stage-2 true when `start_mode` is `auto` or `delayed_auto`.
    pub autostart: bool,
    pub service_kind: ServiceKind,
    pub pid: Option<u64>,
    pub can_stop: bool,
    pub exit_code: u32,
    /// Empty if `exit_code == 0`, otherwise semantic Win32 error description.
    pub exit_code_meaning: String,
    /// Synthetic Stage-2 true when an autostart service is down with a non-zero exit status.
    pub crashed: bool,
    pub trigger_started: bool,
    pub recovery_action: ServiceRecoveryAction,
    pub depends_on_count: u32,
    pub dependents_running: u32,
    pub working_set_mb: u64,
    pub listening_ports: u32,
    pub exposure: ServiceExposure,
    pub binary_path: String,
    pub account: String,
    /// Synthetic Stage-2 true when mutating this service requires privilege elevation for the current caller.
    pub elevation_required: bool,
}

fn fallback_service_exit_meaning(code: u32) -> String {
    match code {
        0 => String::new(),
        2 => "ERROR_FILE_NOT_FOUND: The system cannot find the file specified".into(),
        3 => "ERROR_PATH_NOT_FOUND: The system cannot find the path specified".into(),
        5 => "ERROR_ACCESS_DENIED: Access is denied".into(),
        50 => "ERROR_NOT_SUPPORTED: The request is not supported".into(),
        1053 => "ERROR_SERVICE_REQUEST_TIMEOUT: The service did not respond in a timely fashion".into(),
        1056 => "ERROR_SERVICE_ALREADY_RUNNING".into(),
        1058 => "ERROR_SERVICE_DISABLED: The service cannot be started because it is disabled".into(),
        1060 => "ERROR_SERVICE_DOES_NOT_EXIST".into(),
        1066 => "ERROR_SERVICE_SPECIFIC_ERROR: The service returned a service-specific error code".into(),
        1067 => "ERROR_PROCESS_ABORTED: The process terminated unexpectedly".into(),
        1068 => "ERROR_SERVICE_DEPENDENCY_FAIL: The dependency service or group failed to start".into(),
        1069 => "ERROR_SERVICE_LOGON_FAILED: The service did not start due to a logon failure".into(),
        1077 => "ERROR_SERVICE_NEVER_STARTED: No attempts to start the service have been made since last boot".into(),
        other => format!("Win32 exit code {other}"),
    }
}

impl ServiceRecord {
    pub fn from_atom(atom: RawServiceAtom) -> Self {
        let autostart = matches!(
            atom.start_mode,
            ServiceStartMode::auto | ServiceStartMode::delayed_auto
        );
        // Win32 ERROR_SERVICE_NEVER_STARTED is 1077 (0x435), which is benign on lazy/triggered autostart services.
        // Non-zero, non-1077 exit codes on autostart services remain genuine failures even when trigger-started.
        let crashed = autostart
            && atom.status == ServiceStatus::down
            && atom.exit_code != 0
            && atom.exit_code != 1077;
        let exit_code_meaning = if atom.exit_code == 0 {
            String::new()
        } else if !atom.exit_code_meaning.trim().is_empty() {
            atom.exit_code_meaning
        } else {
            fallback_service_exit_meaning(atom.exit_code)
        };
        let category = classify_service_category(
            &atom.id,
            &atom.display_name,
            &atom.description,
            atom.service_kind,
        );
        let semantic_desc = if atom.description.trim().is_empty() {
            synthesize_service_description(&atom.id, &atom.display_name, category)
        } else {
            atom.description
        };
        let elevation_required = !atom.caller_elevated;
        Self {
            id: atom.id,
            display_name: atom.display_name,
            description: semantic_desc,
            category,
            status: atom.status,
            start_mode: atom.start_mode,
            autostart,
            service_kind: atom.service_kind,
            pid: atom.pid,
            can_stop: atom.can_stop,
            exit_code: atom.exit_code,
            exit_code_meaning,
            crashed,
            trigger_started: atom.trigger_started,
            recovery_action: atom.recovery_action,
            depends_on_count: atom.depends_on_count,
            dependents_running: atom.dependents_running,
            working_set_mb: atom.working_set_mb,
            listening_ports: atom.listening_ports,
            exposure: atom.exposure,
            binary_path: atom.binary_path,
            account: atom.account,
            elevation_required,
        }
    }
}

#[rules]
impl ServiceRecord {
    /// Autostart services should not terminate unexpectedly with a non-zero exit code.
    #[must("SERVICE_NOT_CRASHED")]
    pub fn not_crashed(&self) -> bool {
        !self.crashed
    }
}

fn classify_service_category(
    id: &str,
    display_name: &str,
    description: &str,
    kind: ServiceKind,
) -> ServiceCategory {
    if matches!(kind, ServiceKind::kernel_driver | ServiceKind::fs_driver) {
        return ServiceCategory::hardware_driver;
    }
    let hay = format!(
        "{} {} {}",
        id.to_ascii_lowercase(),
        display_name.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );
    if hay.contains("docker")
        || hay.contains("hyper-v")
        || hay.contains("vmcompute")
        || hay.contains("wsl")
        || hay.contains("container")
        || hay.contains("virtual")
    {
        ServiceCategory::virtualization_containers
    } else if hay.contains("defender")
        || hay.contains("firewall")
        || hay.contains("mpssvc")
        || hay.contains("security")
        || hay.contains("crypt")
        || hay.contains("vault")
        || hay.contains("keyiso")
        || hay.contains("samss")
        || hay.contains("bitlocker")
        || hay.contains("auth")
    {
        ServiceCategory::security
    } else if hay.contains("dhcp")
        || hay.contains("dns")
        || hay.contains("dnscache")
        || hay.contains("netman")
        || hay.contains("nlasvc")
        || hay.contains("wlan")
        || hay.contains("lanman")
        || hay.contains("tcpip")
        || hay.contains("winhttp")
        || hay.contains("ssh")
        || hay.contains("socket")
        || hay.contains("network")
    {
        ServiceCategory::network
    } else if hay.contains("vss")
        || hay.contains("volume")
        || hay.contains("storage")
        || hay.contains("disk")
        || hay.contains("defrag")
        || hay.contains("ntfs")
    {
        ServiceCategory::storage
    } else if hay.contains("audio")
        || hay.contains("nvidia")
        || hay.contains("amd")
        || hay.contains("display")
        || hay.contains("graphics")
        || hay.contains("directx")
    {
        ServiceCategory::graphics_audio
    } else if hay.contains("update")
        || hay.contains("wuauserv")
        || hay.contains("diagtrack")
        || hay.contains("telemetry")
        || hay.contains("wer")
        || hay.contains("eventlog")
    {
        ServiceCategory::telemetry_update
    } else if hay.contains("themes")
        || hay.contains("uxsms")
        || hay.contains("shell")
        || hay.contains("clipboard")
        || hay.contains("user")
        || hay.contains("fontcache")
        || hay.contains("spooler")
    {
        ServiceCategory::desktop_shell
    } else if hay.contains("rpc")
        || hay.contains("dcom")
        || hay.contains("winmgmt")
        || hay.contains("plugplay")
        || hay.contains("power")
        || hay.contains("schedule")
        || hay.contains("lsm")
        || hay.contains("windows")
    {
        ServiceCategory::core_os
    } else {
        ServiceCategory::application
    }
}

fn synthesize_service_description(
    id: &str,
    display_name: &str,
    category: ServiceCategory,
) -> String {
    let cat_label = match category {
        ServiceCategory::network => "network connectivity and transport",
        ServiceCategory::security => "host security, cryptography, or access control",
        ServiceCategory::storage => "disk, volume, or filesystem management",
        ServiceCategory::graphics_audio => "display, GPU, or audio subsystem",
        ServiceCategory::desktop_shell => "interactive user session and desktop environment",
        ServiceCategory::virtualization_containers => {
            "virtualization, hypervisor, or container runtime"
        }
        ServiceCategory::telemetry_update => "diagnostics, event logging, or software updates",
        ServiceCategory::hardware_driver => "kernel-mode hardware or filesystem driver",
        ServiceCategory::core_os => "core operating system runtime infrastructure",
        ServiceCategory::application => "installed third-party or userland application service",
    };
    format!("{display_name} ({id}) — {cat_label}.")
}

// ============================================================================
// 5. PROCESSES (Archetype: Lifecycle Entities)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessStatus {
    running,
    system_idle,
}

#[derive(Clone, Debug)]
pub struct RawProcessAtom {
    pub pid: u64,
    pub parent_pid: u64,
    pub name: String,
    pub working_set_mb: u64,
    pub private_mb: u64,
    pub threads: u32,
    pub exe_path: String,
    pub host_total_dram_mb: u64,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecord {
    pub id: u64,
    pub parent_pid: u64,
    pub name: String,
    pub status: ProcessStatus,
    pub working_set_mb: u64,
    pub private_mb: u64,
    pub threads: u32,
    /// Synthetic Stage-2 fraction of total physical DRAM held by this process (`0.0..=1.0`).
    pub memory_share: f64,
    pub exe_path: String,
}

impl ProcessRecord {
    pub fn from_atom(atom: RawProcessAtom) -> Self {
        let status = if atom.pid == 0 {
            ProcessStatus::system_idle
        } else {
            ProcessStatus::running
        };
        let memory_share = round_ratio(atom.working_set_mb, atom.host_total_dram_mb);
        Self {
            id: atom.pid,
            parent_pid: atom.parent_pid,
            name: atom.name,
            status,
            working_set_mb: atom.working_set_mb,
            private_mb: atom.private_mb,
            threads: atom.threads,
            memory_share,
            exe_path: atom.exe_path,
        }
    }
}
