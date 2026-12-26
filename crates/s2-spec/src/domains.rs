use crate::impact::DependencyRelation;
use crate::observation::{CoverageState, ObservationCoverage};
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The four canonical structural archetypes of S².
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Archetype {
    pool_and_claims,
    topology_and_bindings,
    lifecycle_entities,
    signals_and_streams,
}

impl Archetype {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::pool_and_claims => "Pool & Claims",
            Self::topology_and_bindings => "Topology & Bindings",
            Self::lifecycle_entities => "Lifecycle Entities",
            Self::signals_and_streams => "Signals & Streams",
        }
    }
}

/// Caller OS token privilege / integrity level.
#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ElevationLevel {
    standard,
    elevated,
    system,
}

impl ElevationLevel {
    pub fn is_privileged(self) -> bool {
        matches!(self, Self::elevated | Self::system)
    }
}

/// Cold, zero-I/O adapter identity and active host capability facets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub adapter_id: String,
    pub os_family: String,
    pub arch: String,
    pub caller_user: String,
    pub elevation: ElevationLevel,
    pub capabilities: Vec<String>,
}

/// Resource pressure bands synthesized consistently across memory and storage pools.
#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PressureLevel {
    ok,
    elevated,
    high,
    critical,
}

impl PressureLevel {
    pub fn from_ratio(ratio: f64) -> Self {
        if ratio >= 0.94 {
            Self::critical
        } else if ratio >= 0.85 {
            Self::high
        } else if ratio >= 0.72 {
            Self::elevated
        } else {
            Self::ok
        }
    }
}

pub fn round_ratio(used: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        let raw = (used as f64) / (total as f64);
        (raw * 10_000.0).round() / 10_000.0
    }
}

// ============================================================================
// 1. MEMORY POOLS (Archetype: Pool & Claims — DRAM + Commit + DXGI GPU VRAM)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryMedium {
    dram,
    vram,
    shared_gpu,
    commit,
}

/// Provenance and measurement scope of a [`MemoryPool`]'s `available_mb` / `used_mb` readings.
///
/// Preserves reported free memory, driver reservations, OS budgets, computed estimates, and
/// capacity-only pools as distinct evidence so downstream queries and workload planners never
/// conflate an OS budget or missing counter with guaranteed free dedicated memory.
#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum MemoryMeasurementKind {
    /// Directly reported free/available headroom (e.g., `/proc/meminfo` `MemAvailable`,
    /// Win32 `GlobalMemoryStatusEx`, `nvidia-smi` `memory.free` preserving driver reservations).
    #[default]
    direct_free,
    /// Computed as `total_mb - measured_used_mb` from system-wide usage counters
    /// (e.g., Linux DRM `mem_info_vram_used`, Win32 PDH `\GPU Adapter Memory(*)\Dedicated Usage`).
    computed_from_usage,
    /// OS per-process/policy allocation budget (`DXGI_QUERY_VIDEO_MEMORY_INFO` `Budget - CurrentUsage`).
    /// Distinct from cross-process free physical VRAM.
    os_budget,
    /// Total capacity is known, but live usage/free counters are absent or unreadable.
    /// `available_mb` is `0` and `available_measured` is `false` — missing usage NEVER implies 100% free.
    capacity_only,
}

impl MemoryMeasurementKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::direct_free => "direct_free",
            Self::computed_from_usage => "computed_from_usage",
            Self::os_budget => "os_budget",
            Self::capacity_only => "capacity_only",
        }
    }
}

/// Optional measurement provenance supplied by OS adapters alongside [`RawMemoryPoolAtom`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvidence {
    pub measurement_kind: MemoryMeasurementKind,
    pub measurement_source: String,
    pub reported_free_mb: Option<u64>,
    pub reserved_mb: Option<u64>,
    pub os_budget_mb: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct RawMemoryPoolAtom {
    pub id: String,
    pub name: String,
    pub medium: MemoryMedium,
    pub adapter: String,
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryPool {
    pub id: String,
    pub name: String,
    pub medium: MemoryMedium,
    pub adapter: String,
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
    /// Directly reported free memory in MiB when the backend exposes a native free counter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_free_mb: Option<u64>,
    /// Driver/firmware reserved memory in MiB when distinguishable (e.g. `nvidia-smi` `total - used - free`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_mb: Option<u64>,
    /// OS allocation budget in MiB when reported (e.g. DXGI `Budget`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_budget_mb: Option<u64>,
    /// Measurement scope classifying how `available_mb` / `used_mb` were obtained.
    #[serde(default)]
    pub measurement_kind: MemoryMeasurementKind,
    /// Native source identifier (e.g. `linux:nvidia-smi`, `linux:drm_sysfs`, `win32:pdh_gpu_adapter_memory`).
    #[serde(default)]
    pub measurement_source: String,
    /// True when live usage/free counters were measured; false for `capacity_only` pools.
    #[serde(default = "default_true")]
    pub available_measured: bool,
    /// Synthetic Stage-2 utilization ratio (`0.0..=1.0`, `0.0` when `!available_measured`).
    pub usage_ratio: f64,
    /// Synthetic Stage-2 pressure classification.
    pub pressure: PressureLevel,
    /// Synthetic Stage-2 true when backed by dedicated physical chips (DRAM or discrete VRAM).
    pub dedicated: bool,
}

fn default_true() -> bool {
    true
}

impl MemoryPool {
    pub fn from_atom(atom: RawMemoryPoolAtom) -> Self {
        let reported_free_mb = Some(atom.available_mb);
        Self::from_measured(
            atom,
            MemoryEvidence {
                measurement_kind: MemoryMeasurementKind::direct_free,
                measurement_source: "native".to_owned(),
                reported_free_mb,
                reserved_mb: None,
                os_budget_mb: None,
            },
        )
    }

    /// Constructs a [`MemoryPool`] with explicit measurement provenance.
    ///
    /// Enforces the invariant that [`MemoryMeasurementKind::capacity_only`] ALWAYS sets
    /// `used_mb = 0`, `available_mb = 0`, `available_measured = false`, `usage_ratio = 0.0`,
    /// and `pressure = PressureLevel::ok` so missing usage counters can NEVER masquerade as
    /// 100% free memory.
    pub fn from_measured(atom: RawMemoryPoolAtom, evidence: MemoryEvidence) -> Self {
        let dedicated = matches!(atom.medium, MemoryMedium::dram | MemoryMedium::vram);
        let available_measured = evidence.measurement_kind != MemoryMeasurementKind::capacity_only;
        let (used_mb, available_mb, usage_ratio, pressure) = if available_measured {
            let used = atom.used_mb.min(atom.total_mb);
            let avail = atom.available_mb.min(atom.total_mb);
            let ratio = round_ratio(used, atom.total_mb);
            let press = PressureLevel::from_ratio(ratio);
            (used, avail, ratio, press)
        } else {
            (0, 0, 0.0, PressureLevel::ok)
        };
        Self {
            id: atom.id,
            name: atom.name,
            medium: atom.medium,
            adapter: atom.adapter,
            total_mb: atom.total_mb,
            used_mb,
            available_mb,
            reported_free_mb: if available_measured {
                evidence.reported_free_mb
            } else {
                None
            },
            reserved_mb: evidence.reserved_mb,
            os_budget_mb: evidence.os_budget_mb,
            measurement_kind: evidence.measurement_kind,
            measurement_source: evidence.measurement_source,
            available_measured,
            usage_ratio,
            pressure,
            dedicated,
        }
    }
}

#[rules]
impl MemoryPool {
    /// Memory and VRAM pools should keep at least 10% headroom to avoid paging or PCIe thrash.
    #[should("MEM_POOL_HEADROOM")]
    pub fn healthy_headroom(&self) -> bool {
        !self.available_measured || self.total_mb == 0 || self.usage_ratio < 0.90
    }
}

// ============================================================================
// 2. STORAGE VOLUMES (Archetype: Pool & Claims)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusFamily {
    pci,
    nvme,
    sata,
    usb,
    raid,
    bluetooth,
    acpi,
    virtual_bus,
    unknown,
}

#[derive(Clone, Debug)]
pub struct RawStorageVolumeAtom {
    pub id: String,
    pub mount: String,
    pub label: String,
    pub filesystem: String,
    pub bus: BusFamily,
    pub removable: bool,
    pub readonly: bool,
    pub total_mb: u64,
    pub available_mb: u64,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StorageVolume {
    pub id: String,
    pub mount: String,
    pub label: String,
    pub filesystem: String,
    pub bus: BusFamily,
    pub removable: bool,
    pub readonly: bool,
    /// Synthetic capability facet: true when volume supports Windows Volume Shadow Copy (NTFS/ReFS fixed).
    pub vss_capable: bool,
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
    /// Synthetic Stage-2 usage ratio (`0.0..=1.0`).
    pub usage_ratio: f64,
    /// Synthetic Stage-2 pressure classification.
    pub pressure: PressureLevel,
}

impl StorageVolume {
    pub fn from_atom(atom: RawStorageVolumeAtom) -> Self {
        let used_mb = atom.total_mb.saturating_sub(atom.available_mb);
        let usage_ratio = round_ratio(used_mb, atom.total_mb);
        let pressure = if atom.readonly {
            PressureLevel::ok
        } else {
            PressureLevel::from_ratio(usage_ratio)
        };
        let fs_upper = atom.filesystem.to_ascii_uppercase();
        let vss_capable = !atom.removable
            && !atom.readonly
            && (fs_upper == "NTFS" || fs_upper == "REFS");
        Self {
            id: atom.id,
            mount: atom.mount,
            label: atom.label,
            filesystem: atom.filesystem,
            bus: atom.bus,
            removable: atom.removable,
            readonly: atom.readonly,
            vss_capable,
            total_mb: atom.total_mb,
            used_mb,
            available_mb: atom.available_mb,
            usage_ratio,
            pressure,
        }
    }
}

#[rules]
impl StorageVolume {
    /// Writable filesystems degrade and risk allocation failures above 92% utilization.
    #[should("STORAGE_VOLUME_HEADROOM")]
    pub fn healthy_headroom(&self) -> bool {
        self.readonly || self.total_mb == 0 || self.usage_ratio < 0.92
    }
}

// ============================================================================
// 3. DEVICES & TOPOLOGY (Archetype: Topology & Bindings)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceClass {
    gpu,
    storage,
    net,
    usb,
    display,
    audio,
    input,
    bluetooth,
    system,
    other,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectorType {
    pcie,
    m2_nvme,
    usb_c,
    usb_a,
    sata,
    display_out,
    wireless,
    internal,
    virtual_port,
    unknown,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PortForm {
    type_c,
    type_a,
    card_edge,
    m2,
    sata_bay,
    display_port,
    radio,
    embedded,
    software,
    unknown,
}

/// Decodes standard Windows ConfigManager `CM_PROB_*` problem codes into human-readable reasons.
pub fn decode_cm_problem(code: u32) -> &'static str {
    match code {
        0 => "OK",
        1 => "CM_PROB_NOT_CONFIGURED",
        10 => "CM_PROB_FAILED_START: This device cannot start",
        12 => "CM_PROB_NORMAL_CONFLICT: Not enough free resources",
        14 => "CM_PROB_NEED_RESTART: Restart required",
        18 => "CM_PROB_REINSTALL: Reinstall drivers",
        22 => "CM_PROB_DISABLED: Device is disabled",
        24 => "CM_PROB_DEVICE_NOT_THERE",
        28 => "CM_PROB_FAILED_INSTALL: Drivers not installed",
        31 => "CM_PROB_FAILED_ADD: Windows cannot load the drivers required for this device",
        32 => "CM_PROB_DISABLED_SERVICE",
        37 => "CM_PROB_FAILED_DRIVER_ENTRY",
        39 => "CM_PROB_DRIVER_FAILED_LOAD",
        43 => "CM_PROB_FAILED_POST_START: Device reported problems and was stopped",
        45 => "CM_PROB_PHANTOM: Hardware not currently connected",
        48 => "CM_PROB_DRIVER_BLOCKED",
        52 => "CM_PROB_UNSIGNED_DRIVER",
        _ => "CM_PROB_UNKNOWN: Device Manager reported a driver/hardware fault",
    }
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BindingState {
    bound,
    degraded,
    unbound,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DevicePort {
    /// Synthetic physical geometry (`usb_c`, `pcie`, `m2_nvme`, etc.) distinct from negotiated protocol speed.
    pub connector: ConnectorType,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceBus {
    pub family: BusFamily,
    pub speed_mbps: Option<u64>,
    pub max_mbps: Option<u64>,
    /// Synthetic Stage-2 true when negotiated link speed is strictly below rated capability.
    pub bottlenecked: bool,
}

#[derive(Clone, Debug)]
pub struct RawDeviceAtom {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub class: DeviceClass,
    pub vendor: String,
    pub bus_family: BusFamily,
    pub port_form: PortForm,
    pub present_driver: bool,
    pub problem_code: u32,
    pub speed_mbps: Option<u64>,
    pub max_mbps: Option<u64>,
    pub link_detail: Option<String>,
    pub vram_mb: Option<u64>,
    pub driver_service: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub export_target: Option<String>,
    pub native_instance_id: String,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub class: DeviceClass,
    pub vendor: String,
    pub binding: BindingState,
    pub problem_code: u32,
    /// Synthetic Stage-2 human-readable explanation of `problem_code`.
    pub problem_reason: String,
    pub port: DevicePort,
    pub bus: DeviceBus,
    pub link_detail: Option<String>,
    pub vram_mb: Option<u64>,
    pub driver_service: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub export_target: Option<String>,
    pub native_instance_id: String,
}

impl DeviceRecord {
    pub fn from_atom(atom: RawDeviceAtom) -> Self {
        let connector = match (atom.class, atom.bus_family, atom.port_form) {
            (_, _, PortForm::display_port) => ConnectorType::display_out,
            (DeviceClass::display, _, PortForm::unknown) => ConnectorType::display_out,
            (_, BusFamily::sata, _) | (_, _, PortForm::sata_bay) => ConnectorType::sata,
            (_, BusFamily::usb, PortForm::type_c) => ConnectorType::usb_c,
            (_, BusFamily::usb, PortForm::type_a) => ConnectorType::usb_a,
            (_, BusFamily::nvme, _) | (_, _, PortForm::m2) => ConnectorType::m2_nvme,
            (_, BusFamily::pci, _) | (_, _, PortForm::card_edge) => ConnectorType::pcie,
            (_, BusFamily::bluetooth, _) | (_, _, PortForm::radio) => ConnectorType::wireless,
            (_, BusFamily::virtual_bus, _) | (_, _, PortForm::software) => {
                ConnectorType::virtual_port
            }
            (_, BusFamily::acpi, _) | (_, _, PortForm::embedded) => ConnectorType::internal,
            _ => ConnectorType::unknown,
        };
        let binding = if atom.problem_code != 0 {
            BindingState::degraded
        } else if atom.present_driver {
            BindingState::bound
        } else {
            BindingState::unbound
        };
        let problem_reason = decode_cm_problem(atom.problem_code).to_owned();
        let bottlenecked = matches!(
            (atom.speed_mbps, atom.max_mbps),
            (Some(cur), Some(max)) if cur > 0 && cur < max
        );
        Self {
            id: atom.id,
            parent_id: atom.parent_id,
            name: atom.name,
            class: atom.class,
            vendor: atom.vendor,
            binding,
            problem_code: atom.problem_code,
            problem_reason,
            port: DevicePort { connector },
            bus: DeviceBus {
                family: atom.bus_family,
                speed_mbps: atom.speed_mbps,
                max_mbps: atom.max_mbps,
                bottlenecked,
            },
            link_detail: atom.link_detail,
            vram_mb: atom.vram_mb,
            driver_service: atom.driver_service,
            driver_version: atom.driver_version,
            driver_date: atom.driver_date,
            export_target: atom.export_target,
            native_instance_id: atom.native_instance_id,
        }
    }
}

#[rules]
impl DeviceRecord {
    /// Hardware devices should bind cleanly without Windows ConfigManager problem codes.
    #[must("DEVICE_DRIVER_HEALTHY")]
    pub fn healthy_binding(&self) -> bool {
        self.binding != BindingState::degraded
    }

    /// Physical links (USB-C, PCIe, Ethernet) should negotiate at full rated bandwidth.
    #[should("DEVICE_LINK_FULL_SPEED")]
    pub fn unbottlenecked_link(&self) -> bool {
        !self.bus.bottlenecked
    }
}

/// Companion cross-domain relation rows powering `devices having exports where ...`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceExport {
    pub id: String,
    pub device_id: String,
    pub domain: String,
    pub target_id: String,
}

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
        ServiceCategory::virtualization_containers => "virtualization, hypervisor, or container runtime",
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

// ============================================================================
// 6. LISTENING & ACTIVE SOCKETS (Archetype: Topology & Bindings — `.exposure`)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocketProto {
    tcp,
    udp,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocketState {
    listen,
    established,
    bound,
    other,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExposureScope {
    loopback,
    lan,
    wildcard,
    public,
}

#[derive(Clone, Debug)]
pub struct RawSocketAtom {
    pub protocol: SocketProto,
    pub local_addr: String,
    pub port: u64,
    pub state: SocketState,
    pub pid: Option<u64>,
    pub process_name: String,
}

#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketBinding {
    pub id: String,
    pub protocol: SocketProto,
    pub local_addr: String,
    pub port: u64,
    pub state: SocketState,
    pub pid: Option<u64>,
    pub process_name: String,
    /// Synthetic Stage-2 network reachability classification (`loopback`, `lan`, `wildcard`, `public`).
    pub exposure: ExposureScope,
}

impl SocketBinding {
    pub fn from_atom(atom: RawSocketAtom) -> Self {
        let exposure = classify_ip_exposure(&atom.local_addr);
        let id = format!(
            "{:?}-{}:{}-{}",
            atom.protocol,
            atom.local_addr,
            atom.port,
            atom.pid
                .map_or_else(|| "unpriv".to_owned(), |p| p.to_string())
        );
        Self {
            id,
            protocol: atom.protocol,
            local_addr: atom.local_addr,
            port: atom.port,
            state: atom.state,
            pid: atom.pid,
            process_name: atom.process_name,
            exposure,
        }
    }
}

#[rules]
impl SocketBinding {
    /// Sensitive database, management, and RPC ports should not bind wildcard (`0.0.0.0` / `::`) unintentionally.
    #[should("SENSITIVE_PORT_EXPOSURE")]
    pub fn safe_sensitive_exposure(&self) -> bool {
        let sensitive = matches!(
            self.port,
            2375 | 3306 | 3389 | 5432 | 5900 | 6379 | 9200 | 11211 | 27017
        );
        !(sensitive
            && matches!(
                self.exposure,
                ExposureScope::wildcard | ExposureScope::public
            ))
    }
}

pub fn classify_ip_exposure(addr: &str) -> ExposureScope {
    let trimmed = addr.trim().trim_matches(['[', ']']);
    if trimmed == "0.0.0.0" || trimmed == "::" || trimmed == "*" {
        return ExposureScope::wildcard;
    }
    if trimmed == "127.0.0.1"
        || trimmed == "::1"
        || trimmed.starts_with("127.")
        || trimmed.eq_ignore_ascii_case("localhost")
    {
        return ExposureScope::loopback;
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                if v4.is_unspecified() {
                    ExposureScope::wildcard
                } else if v4.is_loopback() {
                    ExposureScope::loopback
                } else if v4.is_private() || v4.is_link_local() {
                    ExposureScope::lan
                } else {
                    ExposureScope::public
                }
            }
            std::net::IpAddr::V6(v6) => {
                if v6.is_unspecified() {
                    ExposureScope::wildcard
                } else if v6.is_loopback() {
                    ExposureScope::loopback
                } else if (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                {
                    ExposureScope::lan
                } else {
                    ExposureScope::public
                }
            }
        };
    }
    ExposureScope::lan
}

// ============================================================================
// 7. SIGNALS & METRICS (Archetype: Signals & Streams)
// ============================================================================

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub id: String,
    pub subsystem: String,
    /// Normalized saturation/utilization ratio (`0.0..=1.0`) — no two-turn counter math required.
    pub utilization_ratio: f64,
    pub pressure: PressureLevel,
    pub current_value: f64,
    pub capacity_value: f64,
    pub unit: String,
    pub detail: String,
}

impl MetricSample {
    pub fn new(
        id: impl Into<String>,
        subsystem: impl Into<String>,
        utilization_ratio: f64,
        current_value: f64,
        capacity_value: f64,
        unit: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        let clamped = utilization_ratio.clamp(0.0, 1.0);
        let rounded = (clamped * 10_000.0).round() / 10_000.0;
        Self {
            id: id.into(),
            subsystem: subsystem.into(),
            utilization_ratio: rounded,
            pressure: PressureLevel::from_ratio(rounded),
            current_value,
            capacity_value,
            unit: unit.into(),
            detail: detail.into(),
        }
    }
}

// ============================================================================
// 8. HOST ROLLUP (`this`) & DOCTOR ANOMALIES (`doctor`)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnomalySeverity {
    advisory,
    warning,
    critical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnomalyFinding {
    pub code: String,
    pub severity: AnomalySeverity,
    pub domain: String,
    pub entity_id: String,
    pub summary: String,
    pub inspect_cmd: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub hostname: String,
    pub health: CardHealth,
    pub coverage: ObservationCoverage,
    pub total_checks_evaluated: usize,
    pub anomaly_count: usize,
    pub findings: Vec<AnomalyFinding>,
}

impl DoctorReport {
    /// Returns `true` only when all required domains completed cleanly with zero findings.
    pub const fn is_healthy(&self) -> bool {
        matches!(self.health, CardHealth::Ok)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThisRollup {
    pub target: String,
    pub hostname: String,
    pub os_family: String,
    pub os_version: String,
    pub kernel_build: String,
    pub arch: String,
    pub cpu_brand: String,
    pub physical_cores: u32,
    pub logical_cpus: u32,
    pub cpu_usage_ratio: f64,
    pub uptime_secs: u64,
    pub caller_user: String,
    pub elevation: ElevationLevel,
    pub capabilities: Vec<String>,
    pub dram_total_mb: u64,
    pub dram_available_mb: u64,
    pub dram_usage_ratio: f64,
    pub gpu_count: usize,
    pub gpu_primary: Option<String>,
    pub vram_total_mb: u64,
    pub vram_available_mb: u64,
    pub storage_volumes: usize,
    pub storage_total_gb: f64,
    pub storage_available_gb: f64,
    pub services_up: usize,
    pub services_total: usize,
    pub processes_total: usize,
    pub listening_sockets: usize,
    pub wildcard_sockets: usize,
    pub health: CardHealth,
    pub coverage: ObservationCoverage,
    pub anomaly_count: usize,
    pub top_anomalies: Vec<AnomalyFinding>,
}

// ============================================================================
// 9. MACHINE CARD (`card` / Gear-1 mDNS `lan cards`)
// ============================================================================

/// Access posture advertised by a host's `MachineCard`.
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CardMode {
    Local,
    Ro,
    Rw,
}

impl CardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ro => "ro",
            Self::Rw => "rw",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local" => Some(Self::Local),
            "ro" => Some(Self::Ro),
            "rw" => Some(Self::Rw),
            _ => None,
        }
    }
}

/// Canonical 3-state health verdict shared by `doctor`, `this`, and `card`.
///
/// - `Ok`: All required observations completed cleanly with zero findings.
/// - `Attention`: One or more anomaly findings are present (preserving any coverage gaps too).
/// - `Indeterminate`: Zero findings were observed, but at least one required observation failed,
///   expired, lacked permission, or was never collected.
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CardHealth {
    Ok,
    Attention,
    Indeterminate,
}

impl CardHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Attention => "attention",
            Self::Indeterminate => "indeterminate",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ok" | "healthy" => Some(Self::Ok),
            "attention" => Some(Self::Attention),
            "indeterminate" | "unknown" => Some(Self::Indeterminate),
            _ => None,
        }
    }

    /// Single canonical verdict rule shared across `doctor`, `this`, and `card`.
    pub const fn from_audit(findings_count: usize, coverage: &ObservationCoverage) -> Self {
        if findings_count > 0 {
            Self::Attention
        } else if coverage.is_complete() {
            Self::Ok
        } else {
            Self::Indeterminate
        }
    }
}

/// Cryptographic or local trust provenance of a [`MachineCard`].
#[derive(Queryable, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CardTrust {
    Verified,
    #[default]
    Ambient,
    Local,
}

impl CardTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Ambient => "ambient",
            Self::Local => "local",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "verified" => Some(Self::Verified),
            "ambient" => Some(Self::Ambient),
            "local" => Some(Self::Local),
            _ => None,
        }
    }
}

/// Compact, mDNS-TXT-sized hardware, OS, capability, and health identity card for local or LAN peer hosts.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineCard {
    pub id: String,
    pub address: String,
    pub port: u64,
    pub os: String,
    pub distro: String,
    pub arch: String,
    pub init: String,
    pub mode: CardMode,
    pub cpu_brand: String,
    pub cpu_cores: u64,
    pub cpu_threads: u64,
    pub dram_mb: u64,
    pub gpu: String,
    pub vram_mb: u64,
    pub storage_gb: u64,
    #[serde(with = "card_tags")]
    pub storage_buses: Vec<String>,
    #[serde(with = "card_tags")]
    pub caps: Vec<String>,
    pub health: CardHealth,
    pub anomalies: u64,
    #[serde(default)]
    pub coverage: CoverageState,
    #[serde(default)]
    pub trust: CardTrust,
    #[serde(default)]
    pub https_url: String,
}

// LinqR operates on elements. The v1 card and DNS-SD formats carry CSV tokens.
mod card_tags {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn parse(csv: &str) -> Vec<String> {
        csv.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    pub fn serialize<S: Serializer>(tags: &[String], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&tags.join(","))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Tags {
            Csv(String),
            List(Vec<String>),
        }
        Ok(match Tags::deserialize(de)? {
            Tags::Csv(csv) => parse(&csv),
            Tags::List(list) => list,
        })
    }
}

fn truncate_clean(input: &str, max_chars: usize) -> String {
    let trimmed = input.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    trimmed
        .chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Truncates a comma-separated list cleanly on item boundaries so mDNS TXT entries
/// never slice a capability token in half (e.g. `system.clock,syste`).
fn truncate_csv_clean(input: &[String], max_bytes: usize) -> String {
    let mut out = String::new();
    for raw in input {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        let needed = if out.is_empty() {
            item.len()
        } else {
            out.len() + 1 + item.len()
        };
        if needed > max_bytes {
            break;
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(item);
    }
    out
}

impl MachineCard {
    /// Encodes the card into compact DNS-SD TXT `(key, value)` pairs (~220–360 bytes total)
    /// suitable for single-UDP mDNS multicast announcements.
    pub fn to_mdns_txt(&self) -> Vec<(String, String)> {
        vec![
            ("v".to_owned(), "1".to_owned()),
            ("os".to_owned(), truncate_clean(&self.os, 16)),
            ("distro".to_owned(), truncate_clean(&self.distro, 48)),
            ("arch".to_owned(), truncate_clean(&self.arch, 16)),
            ("init".to_owned(), truncate_clean(&self.init, 16)),
            ("mode".to_owned(), self.mode.as_str().to_owned()),
            ("cpu".to_owned(), truncate_clean(&self.cpu_brand, 48)),
            (
                "cores".to_owned(),
                format!("{}/{}", self.cpu_cores, self.cpu_threads),
            ),
            ("dram".to_owned(), self.dram_mb.to_string()),
            ("gpu".to_owned(), truncate_clean(&self.gpu, 48)),
            ("vram".to_owned(), self.vram_mb.to_string()),
            ("stor".to_owned(), self.storage_gb.to_string()),
            ("buses".to_owned(), truncate_csv_clean(&self.storage_buses, 48)),
            ("caps".to_owned(), truncate_csv_clean(&self.caps, 128)),
            ("health".to_owned(), self.health.as_str().to_owned()),
            ("anom".to_owned(), self.anomalies.to_string()),
            ("cov".to_owned(), self.coverage.as_str().to_owned()),
        ]
    }

    /// Reconstructs a [`MachineCard`] from discovered DNS-SD TXT `(key, value)` pairs.
    pub fn from_mdns_txt(
        id: &str,
        address: &str,
        port: u64,
        txt: &[(String, String)],
    ) -> Option<Self> {
        let map: BTreeMap<&str, &str> = txt
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let os = map.get("os").copied()?.trim();
        let arch = map.get("arch").copied()?.trim();
        if id.trim().is_empty() || os.is_empty() || arch.is_empty() {
            return None;
        }

        let (cpu_cores, cpu_threads) = if let Some(cores_val) = map.get("cores") {
            let (c, t) = cores_val.split_once('/')?;
            (c.trim().parse::<u64>().ok()?, t.trim().parse::<u64>().ok()?)
        } else {
            (0, 0)
        };

        let mode = map
            .get("mode")
            .and_then(|v| CardMode::parse(v))
            .unwrap_or(CardMode::Ro);

        let dram_mb = map
            .get("dram")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let vram_mb = map
            .get("vram")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let storage_gb = map
            .get("stor")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let anomalies = map
            .get("anom")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let coverage = map
            .get("cov")
            .and_then(|v| CoverageState::parse(v))
            .unwrap_or(CoverageState::Available);
        let health = map
            .get("health")
            .and_then(|v| CardHealth::parse(v))
            .unwrap_or(if anomalies > 0 {
                CardHealth::Attention
            } else if coverage.is_complete() {
                CardHealth::Ok
            } else {
                CardHealth::Indeterminate
            });

        Some(Self {
            id: id.trim().to_owned(),
            address: address.trim().to_owned(),
            port,
            os: os.to_owned(),
            distro: map.get("distro").copied().unwrap_or(os).trim().to_owned(),
            arch: arch.to_owned(),
            init: map.get("init").copied().unwrap_or("unknown").trim().to_owned(),
            mode,
            cpu_brand: map.get("cpu").copied().unwrap_or("unknown").trim().to_owned(),
            cpu_cores,
            cpu_threads,
            dram_mb,
            gpu: map.get("gpu").copied().unwrap_or("none").trim().to_owned(),
            vram_mb,
            storage_gb,
            storage_buses: card_tags::parse(map.get("buses").copied().unwrap_or("")),
            caps: card_tags::parse(map.get("caps").copied().unwrap_or("")),
            health,
            anomalies,
            coverage,
            trust: CardTrust::Ambient,
            https_url: String::new(),
        })
    }
}

// ============================================================================
// 10. HOST SNAPSHOT & DIFF (`snapshot` / `diff`)
// ============================================================================

/// Single service status transition detected between baseline and live host state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceDelta {
    pub id: String,
    pub before: String,
    pub after: String,
}

/// Point-in-time host baseline snapshot for drift comparison via `s2 diff <path>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSnapshot {
    pub timestamp_ms: u64,
    pub hostname: String,
    pub dram_used_mb: u64,
    pub vram_used_mb: u64,
    pub sockets: Vec<String>,
    pub services: BTreeMap<String, String>,
    pub process_names: BTreeMap<u64, String>,
    pub anomaly_keys: Vec<String>,
}

/// Structured state drift between a saved [`HostSnapshot`] baseline and current live host state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDiff {
    pub baseline_hostname: String,
    pub baseline_timestamp_ms: u64,
    pub current_timestamp_ms: u64,
    pub dram_delta_mb: i64,
    pub vram_delta_mb: i64,
    pub sockets_added: Vec<String>,
    pub sockets_removed: Vec<String>,
    pub services_changed: Vec<ServiceDelta>,
    pub processes_added: Vec<String>,
    pub processes_removed: Vec<String>,
    pub anomalies_added: Vec<String>,
    pub anomalies_removed: Vec<String>,
    pub clean: bool,
}

impl HostDiff {
    /// Computes a deterministic drift report from `baseline` to `current`.
    pub fn between(baseline: &HostSnapshot, current: &HostSnapshot) -> Self {
        let dram_delta_mb = (current.dram_used_mb as i64) - (baseline.dram_used_mb as i64);
        let vram_delta_mb = (current.vram_used_mb as i64) - (baseline.vram_used_mb as i64);

        let base_socks: BTreeSet<&str> = baseline.sockets.iter().map(String::as_str).collect();
        let cur_socks: BTreeSet<&str> = current.sockets.iter().map(String::as_str).collect();
        let sockets_added: Vec<String> = cur_socks
            .difference(&base_socks)
            .map(|s| (*s).to_owned())
            .collect();
        let sockets_removed: Vec<String> = base_socks
            .difference(&cur_socks)
            .map(|s| (*s).to_owned())
            .collect();

        let all_svcs: BTreeSet<&str> = baseline
            .services
            .keys()
            .chain(current.services.keys())
            .map(String::as_str)
            .collect();
        let mut services_changed = Vec::new();
        for svc_id in all_svcs {
            let before = baseline.services.get(svc_id).map(String::as_str);
            let after = current.services.get(svc_id).map(String::as_str);
            if before != after {
                services_changed.push(ServiceDelta {
                    id: svc_id.to_owned(),
                    before: before.unwrap_or("absent").to_owned(),
                    after: after.unwrap_or("absent").to_owned(),
                });
            }
        }

        let processes_added: Vec<String> = current
            .process_names
            .iter()
            .filter(|(pid, _)| !baseline.process_names.contains_key(*pid))
            .map(|(pid, name)| format!("{name} (pid {pid})"))
            .collect();
        let processes_removed: Vec<String> = baseline
            .process_names
            .iter()
            .filter(|(pid, _)| !current.process_names.contains_key(*pid))
            .map(|(pid, name)| format!("{name} (pid {pid})"))
            .collect();

        let base_anoms: BTreeSet<&str> = baseline.anomaly_keys.iter().map(String::as_str).collect();
        let cur_anoms: BTreeSet<&str> = current.anomaly_keys.iter().map(String::as_str).collect();
        let anomalies_added: Vec<String> = cur_anoms
            .difference(&base_anoms)
            .map(|s| (*s).to_owned())
            .collect();
        let anomalies_removed: Vec<String> = base_anoms
            .difference(&cur_anoms)
            .map(|s| (*s).to_owned())
            .collect();

        let clean = sockets_added.is_empty()
            && sockets_removed.is_empty()
            && services_changed.is_empty()
            && processes_added.is_empty()
            && processes_removed.is_empty()
            && anomalies_added.is_empty()
            && anomalies_removed.is_empty();

        Self {
            baseline_hostname: baseline.hostname.clone(),
            baseline_timestamp_ms: baseline.timestamp_ms,
            current_timestamp_ms: current.timestamp_ms,
            dram_delta_mb,
            vram_delta_mb,
            sockets_added,
            sockets_removed,
            services_changed,
            processes_added,
            processes_removed,
            anomalies_added,
            anomalies_removed,
            clean,
        }
    }
}

// ============================================================================
// 11. KOI HORIZONTAL CONTEXT & FULL-STACK EXPLAIN (`explain`)
// ============================================================================

/// Lightweight peer stub for machines known to Koi Certmesh that do not yet expose S².
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KoiPeerStub {
    pub name: String,
    pub address: String,
    pub koi_url: String,
}

/// Local reverse-proxy / MeshHttps route published by Koi on this host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KoiRouteInfo {
    pub prefix: String,
    pub fqdn: String,
    pub url: String,
    pub upstream: String,
    pub source: String,
    pub loopback_only: bool,
}

/// Horizontal space summary discovered opportunistically from a local Koi daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KoiSpaceSummary {
    pub connected: bool,
    pub koi_url: String,
    #[serde(default)]
    pub koi_version: String,
    #[serde(default)]
    pub space_name: String,
    #[serde(default)]
    pub suffix: String,
    #[serde(default)]
    pub machine_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s2_https_url: Option<String>,
    #[serde(default)]
    pub verified_machines: Vec<String>,
    #[serde(default)]
    pub uninstrumented_machines: Vec<KoiPeerStub>,
    #[serde(default)]
    pub local_routes: Vec<KoiRouteInfo>,
    #[serde(default)]
    pub local_offers_count: usize,
}

/// Single diagnostic trace step along either the horizontal (Koi) or vertical (S²) axis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainStep {
    pub axis: String,
    pub layer: String,
    pub status: String,
    pub detail: String,
}

/// Full-stack horizontal (Koi) + vertical (S²) explanation report for a target service or route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainReport {
    pub target: String,
    pub koi_connected: bool,
    pub verdict: String,
    pub steps: Vec<ExplainStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inspect_cmds: Vec<String>,
}
