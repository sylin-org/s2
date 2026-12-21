use crate::S2Response;
use s2_spec::{
    AdapterInfo, AnomalyFinding, AnomalySeverity, BusFamily, CardHealth, CardMode, CardTrust,
    DeviceClass, DeviceExport, DeviceRecord, DoctorReport, ElevationLevel, HostSnapshot,
    KoiSpaceSummary, MachineCard, MemoryMedium, MemoryPool, MetricSample, MutationReceipt,
    PortForm, ProcessRecord, RawDeviceAtom, RawMemoryPoolAtom, RawProcessAtom, RawServiceAtom,
    RawSocketAtom, RawStorageVolumeAtom, ReceiptOutcome, ServiceDependency, ServiceExposure,
    ServiceKind, ServiceRecord, ServiceRecoveryAction, ServiceStartMode, ServiceStatus,
    ServiceVerb, SocketBinding, SocketProto, SocketState, StorageVolume, ThisRollup, round_ratio,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;

#[derive(Debug, Error, Clone, Serialize, Deserialize)]
pub enum S2Error {
    #[error("parse error: {message} (hint: {hint})")]
    Parse { message: String, hint: String },

    #[error("query error on `{domain}`: {message} (hint: {hint})")]
    Query {
        domain: String,
        message: String,
        hint: String,
    },

    #[error("unknown domain `{requested}` — available domains: this, card, lan, doctor, memory, storage, devices, services, processes, sockets, metrics (try `s2 describe`)")]
    UnknownDomain { requested: String },

    #[error("entity `{id}` not found in domain `{domain}`")]
    NotFound { domain: String, id: String },

    #[error("adapter error: {0}")]
    Adapter(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostFacts {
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
}

/// OS Adapter seam implemented per platform (`s2-adapter-windows`, future `s2-adapter-linux`).
pub trait PlatformAdapter: Send + Sync + 'static {
    /// Cold, zero-hardware-wakeup capability & caller identity lookup.
    fn info(&self) -> AdapterInfo;

    fn host_facts(&self) -> Result<HostFacts, S2Error>;
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error>;
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error>;
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error>;
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error>;
    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Ok(Vec::new())
    }
    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error>;
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error>;
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error>;

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error>;

    /// Waits up to `timeout` for a native service state change notification (or sleeps `timeout`).
    /// Returns `true` if woken early by an OS event notification.
    fn wait_service_event(&self, timeout: Duration) -> bool {
        std::thread::sleep(timeout);
        false
    }
}

/// Fleet discovery & Gear-2 remote execution seam (mDNS `lan cards` + HTTP `lan/<target>` fan-out).
pub trait FleetProvider: Send + Sync + 'static {
    /// Gear-1 zero-TCP discovery of peer [`MachineCard`]s (e.g. via mDNS TXT records).
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error>;

    /// Gear-2 targeted remote execution of an S² command against a discovered peer.
    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error>;

    /// Optional opportunistic Koi horizontal space summary (certmesh roster, local routes, HTTPS URL).
    fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
        None
    }

    /// Optional Koi horizontal route/service trace payload for `s2 explain <target>`.
    fn koi_explain(&self, _target: &str) -> Option<serde_json::Value> {
        None
    }
}

/// Default no-op fleet provider used when LAN discovery is disabled or unconfigured.
pub struct NoopFleetProvider;

impl FleetProvider for NoopFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        Ok(Vec::new())
    }

    fn remote_exec(&self, peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
        Err(S2Error::Adapter(format!(
            "fleet provider is not configured to reach peer `{}` ({}:{})",
            peer.id, peer.address, peer.port
        )))
    }
}

fn map_rule_severity(severity: linqr::policy::RuleSeverity, elevated_warn: bool) -> AnomalySeverity {
    match severity {
        linqr::policy::RuleSeverity::Must => AnomalySeverity::warning,
        linqr::policy::RuleSeverity::Warn if elevated_warn => AnomalySeverity::warning,
        linqr::policy::RuleSeverity::Warn => AnomalySeverity::advisory,
    }
}

/// Compute `DoctorReport` using compiled `LinqR` `#[rules]` policies across all host domains.
pub fn evaluate_doctor(
    hostname: &str,
    memory: &[MemoryPool],
    storage: &[StorageVolume],
    devices: &[DeviceRecord],
    sockets: &[SocketBinding],
    services: &[ServiceRecord],
) -> DoctorReport {
    use linqr::prelude::*;

    let mut findings = Vec::new();
    let total_checks =
        memory.len() + storage.len() + devices.len() + sockets.len() + services.len();

    if let Ok(mem_violations) = memory.audit(&MemoryPool::policy()).run() {
        for (row, violations) in mem_violations {
            for v in violations {
                let severity = if row.usage_ratio >= 0.95 {
                    AnomalySeverity::critical
                } else {
                    map_rule_severity(v.severity, false)
                };
                findings.push(AnomalyFinding {
                    code: v.code,
                    severity,
                    domain: "memory".into(),
                    entity_id: row.id.clone(),
                    summary: format!(
                        "Memory pool `{}` ({:?}) is at {:.1}% capacity ({} MiB free of {} MiB)",
                        row.name,
                        row.medium,
                        row.usage_ratio * 100.0,
                        row.available_mb,
                        row.total_mb
                    ),
                    inspect_cmd: format!("s2 memory {}", row.id),
                });
            }
        }
    }

    if let Ok(st_violations) = storage.audit(&StorageVolume::policy()).run() {
        for (row, violations) in st_violations {
            for v in violations {
                let severity = if row.usage_ratio >= 0.95 {
                    AnomalySeverity::critical
                } else {
                    map_rule_severity(v.severity, false)
                };
                findings.push(AnomalyFinding {
                    code: v.code,
                    severity,
                    domain: "storage".into(),
                    entity_id: row.id.clone(),
                    summary: format!(
                        "Volume `{}` ({}) is {:.1}% full ({} MiB free)",
                        row.mount,
                        row.filesystem,
                        row.usage_ratio * 100.0,
                        row.available_mb
                    ),
                    inspect_cmd: format!("s2 storage {}", row.id),
                });
            }
        }
    }

    if let Ok(dev_violations) = devices.audit(&DeviceRecord::policy()).run() {
        for (row, violations) in dev_violations {
            for v in violations {
                if v.code == "DEVICE_DRIVER_HEALTHY" {
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity: map_rule_severity(v.severity, false),
                        domain: "devices".into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Device `{}` has degraded driver binding (Win32 problem_code={}: {})",
                            row.name, row.problem_code, row.problem_reason
                        ),
                        inspect_cmd: format!("s2 device {}", row.id),
                    });
                } else if v.code == "DEVICE_LINK_FULL_SPEED" {
                    let detail_suffix = row
                        .link_detail
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|d| format!(" [{d}]"))
                        .unwrap_or_default();
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity: map_rule_severity(v.severity, true),
                        domain: "devices".into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Device `{}` on {:?} negotiated {} Mbps below rated {} Mbps{}",
                            row.name,
                            row.port.connector,
                            row.bus.speed_mbps.unwrap_or(0),
                            row.bus.max_mbps.unwrap_or(0),
                            detail_suffix
                        ),
                        inspect_cmd: "s2 devices where bus.bottlenecked".into(),
                    });
                }
            }
        }
    }

    if let Ok(sock_violations) = sockets.audit(&SocketBinding::policy()).run() {
        for (row, violations) in sock_violations {
            for v in violations {
                let pid_label = row
                    .pid
                    .map_or_else(|| "unprivileged".to_owned(), |p| p.to_string());
                findings.push(AnomalyFinding {
                    code: v.code,
                    severity: map_rule_severity(v.severity, true),
                    domain: "sockets".into(),
                    entity_id: row.id.clone(),
                    summary: format!(
                        "Sensitive port {}/{:?} ({}, pid {}) is exposed on {:?} ({})",
                        row.port, row.protocol, row.process_name, pid_label, row.exposure, row.local_addr
                    ),
                    inspect_cmd: format!("s2 sockets where port={}", row.port),
                });
            }
        }
    }

    if let Ok(svc_violations) = services.audit(&ServiceRecord::policy()).run() {
        for (row, violations) in svc_violations {
            for v in violations {
                let meaning_suffix = if row.exit_code_meaning.trim().is_empty() {
                    String::new()
                } else {
                    format!(" ({})", row.exit_code_meaning)
                };
                findings.push(AnomalyFinding {
                    code: v.code,
                    severity: map_rule_severity(v.severity, false),
                    domain: "services".into(),
                    entity_id: row.id.clone(),
                    summary: format!(
                        "Autostart service `{}` ({}) is down with non-zero exit_code={}{}",
                        row.id, row.display_name, row.exit_code, meaning_suffix
                    ),
                    inspect_cmd: format!("s2 service {}", row.id),
                });
            }
        }
    }

    DoctorReport {
        hostname: hostname.to_owned(),
        healthy: findings.is_empty(),
        total_checks_evaluated: total_checks,
        anomaly_count: findings.len(),
        findings,
    }
}

pub fn assemble_this_rollup(adapter: &dyn PlatformAdapter) -> Result<ThisRollup, S2Error> {
    let info = adapter.info();
    let facts = adapter.host_facts()?;
    let memory = adapter.memory_pools()?;
    let storage = adapter.storage_volumes()?;
    let (devices, _) = adapter.devices()?;
    let services = adapter.services(None)?;
    let processes = adapter.processes()?;
    let sockets = adapter.sockets()?;

    let doctor = evaluate_doctor(
        &facts.hostname,
        &memory,
        &storage,
        &devices,
        &sockets,
        &services,
    );

    let dram = memory.iter().find(|m| m.medium == MemoryMedium::dram);
    let dram_total_mb = dram.map_or(0, |m| m.total_mb);
    let dram_available_mb = dram.map_or(0, |m| m.available_mb);
    let dram_usage_ratio = dram.map_or(0.0, |m| m.usage_ratio);

    let vram_pools: Vec<&MemoryPool> = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .collect();
    let vram_total_mb: u64 = vram_pools.iter().map(|m| m.total_mb).sum();
    let vram_available_mb: u64 = vram_pools.iter().map(|m| m.available_mb).sum();

    let gpus: Vec<&DeviceRecord> = devices
        .iter()
        .filter(|d| d.class == DeviceClass::gpu)
        .collect();
    let gpu_primary = gpus
        .iter()
        .max_by_key(|g| g.vram_mb.unwrap_or(0))
        .map(|g| g.name.clone());

    let storage_total_mb: u64 = storage.iter().map(|s| s.total_mb).sum();
    let storage_avail_mb: u64 = storage.iter().map(|s| s.available_mb).sum();

    let services_up = services
        .iter()
        .filter(|s| s.status == ServiceStatus::up)
        .count();
    let listening_sockets = sockets
        .iter()
        .filter(|s| s.state == SocketState::listen)
        .count();
    let wildcard_sockets = sockets
        .iter()
        .filter(|s| s.state == SocketState::listen && s.exposure == s2_spec::ExposureScope::wildcard)
        .count();

    let mut top_anomalies = doctor.findings;
    top_anomalies.truncate(5);

    Ok(ThisRollup {
        target: "this".into(),
        hostname: facts.hostname,
        os_family: facts.os_family,
        os_version: facts.os_version,
        kernel_build: facts.kernel_build,
        arch: facts.arch,
        cpu_brand: facts.cpu_brand,
        physical_cores: facts.physical_cores,
        logical_cpus: facts.logical_cpus,
        cpu_usage_ratio: facts.cpu_usage_ratio,
        uptime_secs: facts.uptime_secs,
        caller_user: info.caller_user,
        elevation: info.elevation,
        capabilities: info.capabilities,
        dram_total_mb,
        dram_available_mb,
        dram_usage_ratio,
        gpu_count: gpus.len(),
        gpu_primary,
        vram_total_mb,
        vram_available_mb,
        storage_volumes: storage.len(),
        storage_total_gb: ((storage_total_mb as f64) / 1024.0 * 10.0).round() / 10.0,
        storage_available_gb: ((storage_avail_mb as f64) / 1024.0 * 10.0).round() / 10.0,
        services_up,
        services_total: services.len(),
        processes_total: processes.len(),
        listening_sockets,
        wildcard_sockets,
        anomaly_count: doctor.anomaly_count,
        top_anomalies,
    })
}

fn infer_init_system(info: &AdapterInfo, os_family: &str) -> String {
    if info.capabilities.iter().any(|c| c == "win32_scm") {
        "scm".to_owned()
    } else if info.capabilities.iter().any(|c| c == "systemd") {
        "systemd".to_owned()
    } else if info.capabilities.iter().any(|c| c == "openrc") {
        "openrc".to_owned()
    } else if os_family.eq_ignore_ascii_case("windows") {
        "scm".to_owned()
    } else {
        "unknown".to_owned()
    }
}

/// Assembles a compact, mDNS-TXT-compatible [`MachineCard`] for the local host.
pub fn assemble_machine_card(
    adapter: &dyn PlatformAdapter,
    mode: CardMode,
    port: u64,
) -> Result<MachineCard, S2Error> {
    let info = adapter.info();
    let facts = adapter.host_facts()?;
    let memory = adapter.memory_pools()?;
    let storage = adapter.storage_volumes()?;
    let (devices, _) = adapter.devices()?;
    let services = adapter.services(None)?;
    let sockets = adapter.sockets()?;

    let doctor = evaluate_doctor(
        &facts.hostname,
        &memory,
        &storage,
        &devices,
        &sockets,
        &services,
    );

    let dram_mb = memory
        .iter()
        .find(|m| m.medium == MemoryMedium::dram)
        .map_or(0, |m| m.total_mb);
    let vram_mb: u64 = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .map(|m| m.total_mb)
        .sum();
    let gpu = devices
        .iter()
        .filter(|d| d.class == DeviceClass::gpu)
        .max_by_key(|g| g.vram_mb.unwrap_or(0))
        .map_or_else(|| "none".to_owned(), |g| g.name.clone());

    let storage_total_mb: u64 = storage.iter().map(|s| s.total_mb).sum();
    let storage_gb = ((storage_total_mb as f64) / 1024.0).round() as u64;

    let buses: BTreeSet<String> = storage.iter().map(|s| format!("{:?}", s.bus)).collect();
    let storage_buses = buses.into_iter().collect::<Vec<_>>().join(",");
    let init = infer_init_system(&info, &facts.os_family);
    let caps = info.capabilities.join(",");
    let anomalies = doctor.anomaly_count as u64;
    let health = if anomalies == 0 {
        CardHealth::Ok
    } else {
        CardHealth::Attention
    };

    Ok(MachineCard {
        id: facts.hostname,
        address: "127.0.0.1".to_owned(),
        port,
        os: facts.os_family,
        distro: facts.os_version,
        arch: facts.arch,
        init,
        mode,
        cpu_brand: facts.cpu_brand,
        cpu_cores: u64::from(facts.physical_cores),
        cpu_threads: u64::from(facts.logical_cpus),
        dram_mb,
        gpu,
        vram_mb,
        storage_gb,
        storage_buses,
        caps,
        health,
        anomalies,
        trust: CardTrust::Local,
        https_url: String::new(),
    })
}

/// Enriches a locally assembled [`MachineCard`] with cryptographic trust and MeshHttps URL
/// when an active Koi horizontal space summary recognizes this host.
pub fn enrich_machine_card_with_koi(card: &mut MachineCard, koi: &KoiSpaceSummary) {
    if !koi.connected {
        return;
    }
    let is_verified = koi.verified_machines.iter().any(|m| {
        m.eq_ignore_ascii_case(&card.id)
            || (!koi.machine_name.is_empty() && m.eq_ignore_ascii_case(&koi.machine_name))
    });
    if is_verified {
        card.trust = CardTrust::Verified;
    }
    if let Some(ref url) = koi.s2_https_url
        && !url.trim().is_empty()
    {
        card.https_url = url.clone();
    }
}

/// Captures a point-in-time [`HostSnapshot`] for drift comparison via `s2 diff <path>`.
pub fn capture_host_snapshot(adapter: &dyn PlatformAdapter) -> Result<HostSnapshot, S2Error> {
    let facts = adapter.host_facts()?;
    let memory = adapter.memory_pools()?;
    let storage = adapter.storage_volumes()?;
    let (devices, _) = adapter.devices()?;
    let services = adapter.services(None)?;
    let processes = adapter.processes()?;
    let sockets = adapter.sockets()?;

    let doctor = evaluate_doctor(
        &facts.hostname,
        &memory,
        &storage,
        &devices,
        &sockets,
        &services,
    );

    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);

    let dram_used_mb = memory
        .iter()
        .find(|m| m.medium == MemoryMedium::dram)
        .map_or(0, |m| m.used_mb);
    let vram_used_mb: u64 = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .map(|m| m.used_mb)
        .sum();

    let socket_set: BTreeSet<String> = sockets
        .iter()
        .map(|s| {
            format!(
                "{:?} {}:{} ({})",
                s.protocol, s.local_addr, s.port, s.process_name
            )
        })
        .collect();
    let sockets_list: Vec<String> = socket_set.into_iter().collect();

    let services_map: BTreeMap<String, String> = services
        .into_iter()
        .map(|s| (s.id, format!("{:?}", s.status)))
        .collect();

    let process_names: BTreeMap<u64, String> = processes
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();

    let anomaly_set: BTreeSet<String> = doctor
        .findings
        .into_iter()
        .map(|f| format!("{}:{}:{}", f.domain, f.code, f.entity_id))
        .collect();
    let anomaly_keys: Vec<String> = anomaly_set.into_iter().collect();

    Ok(HostSnapshot {
        timestamp_ms,
        hostname: facts.hostname,
        dram_used_mb,
        vram_used_mb,
        sockets: sockets_list,
        services: services_map,
        process_names,
        anomaly_keys,
    })
}

/// Deterministic Stage-1 hardware fixture adapter for unit and conformance tests.
pub struct FixtureAdapter;

impl PlatformAdapter for FixtureAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: "fixture/windows-sim".into(),
            os_family: "windows".into(),
            arch: "x86_64".into(),
            caller_user: "leo".into(),
            elevation: ElevationLevel::standard,
            capabilities: vec![
                "dxgi_vram".into(),
                "win32_scm".into(),
                "setupapi_topology".into(),
                "iphelper_sockets".into(),
                "ntfs_vss".into(),
            ],
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        Ok(HostFacts {
            hostname: "node-zero".into(),
            os_family: "windows".into(),
            os_version: "Windows 11 Pro".into(),
            kernel_build: "26100".into(),
            arch: "x86_64".into(),
            cpu_brand: "AMD Ryzen 9 7950X".into(),
            physical_cores: 16,
            logical_cpus: 32,
            cpu_usage_ratio: 0.14,
            uptime_secs: 86_400,
        })
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        Ok(vec![
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "dram-system".into(),
                name: "System Physical DRAM".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: 65_536,
                used_mb: 24_576,
                available_mb: 40_960,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "vram-gpu-0".into(),
                name: "NVIDIA GeForce RTX 4090 Dedicated VRAM".into(),
                medium: MemoryMedium::vram,
                adapter: "NVIDIA GeForce RTX 4090".into(),
                total_mb: 24_576,
                used_mb: 4_096,
                available_mb: 20_480,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "shared-gpu-0".into(),
                name: "NVIDIA GeForce RTX 4090 Shared System Aperture".into(),
                medium: MemoryMedium::shared_gpu,
                adapter: "NVIDIA GeForce RTX 4090".into(),
                total_mb: 32_768,
                used_mb: 512,
                available_mb: 32_256,
            }),
        ])
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        Ok(vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "c".into(),
            mount: "C:\\".into(),
            label: "System".into(),
            filesystem: "NTFS".into(),
            bus: BusFamily::nvme,
            removable: false,
            readonly: false,
            total_mb: 1_953_514,
            available_mb: 912_400,
        })])
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        let devs = vec![
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "gpu-0".into(),
                parent_id: None,
                name: "NVIDIA GeForce RTX 4090".into(),
                class: DeviceClass::gpu,
                vendor: "NVIDIA".into(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(32_000),
                max_mbps: Some(32_000),
                link_detail: Some("PCIe Gen4 x16".into()),
                vram_mb: Some(24_576),
                driver_service: Some("nvlddmkm".into()),
                driver_version: Some("32.0.15.6636".into()),
                driver_date: Some("2025-12-03".into()),
                export_target: Some("memory/vram-gpu-0".into()),
                native_instance_id: "PCI\\VEN_10DE&DEV_2684".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "disk-ctrl-0".into(),
                parent_id: None,
                name: "Standard NVM Express Controller".into(),
                class: DeviceClass::storage,
                vendor: "Samsung".into(),
                bus_family: BusFamily::nvme,
                port_form: PortForm::m2,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(64_000),
                max_mbps: Some(64_000),
                link_detail: Some("PCIe Gen4 x4".into()),
                vram_mb: None,
                driver_service: Some("stornvme".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: None,
                native_instance_id: "PCI\\VEN_144D&DEV_A80C".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "disk-1".into(),
                parent_id: Some("disk-ctrl-0".into()),
                name: "Samsung SSD 990 PRO 2TB".into(),
                class: DeviceClass::storage,
                vendor: "Samsung".into(),
                bus_family: BusFamily::nvme,
                port_form: PortForm::m2,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(64_000),
                max_mbps: Some(64_000),
                link_detail: Some("PCIe Gen4 x4".into()),
                vram_mb: None,
                driver_service: Some("disk".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: Some("storage/c".into()),
                native_instance_id: "SCSI\\DISK&VEN_NVME&PROD_SAMSUNG_SSD_990".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "usb-ssd-1".into(),
                parent_id: None,
                name: "Portable NVMe USB-C Enclosure".into(),
                class: DeviceClass::storage,
                vendor: "Realtek".into(),
                bus_family: BusFamily::usb,
                port_form: PortForm::type_c,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(480),
                max_mbps: Some(10_000),
                link_detail: Some("USB 2.0 (480 / 10000 Mbps)".into()),
                vram_mb: None,
                driver_service: Some("USBSTOR".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: Some("storage/e".into()),
                native_instance_id: "USB\\VID_0BDA&PID_9210".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "net-0".into(),
                parent_id: None,
                name: "Realtek PCIe 2.5GbE Family Controller".into(),
                class: DeviceClass::net,
                vendor: "Realtek".into(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(1_000),
                max_mbps: Some(2_500),
                link_detail: Some("1000 / 2500 Mbps".into()),
                vram_mb: None,
                driver_service: Some("rt25cx21".into()),
                driver_version: Some("1125.16.1123.2024".into()),
                driver_date: Some("2024-11-23".into()),
                export_target: None,
                native_instance_id: "PCI\\VEN_10EC&DEV_8125".into(),
            }),
        ];
        let exports = vec![
            DeviceExport {
                id: "exp-0".into(),
                device_id: "gpu-0".into(),
                domain: "memory".into(),
                target_id: "vram-gpu-0".into(),
            },
            DeviceExport {
                id: "exp-1".into(),
                device_id: "disk-1".into(),
                domain: "storage".into(),
                target_id: "c".into(),
            },
            DeviceExport {
                id: "exp-2".into(),
                device_id: "usb-ssd-1".into(),
                domain: "storage".into(),
                target_id: "e".into(),
            },
        ];
        Ok((devs, exports))
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let all = vec![
            ServiceRecord::from_atom(RawServiceAtom {
                id: "RpcSs".into(),
                display_name: "Remote Procedure Call (RPC)".into(),
                description: "The RPCSS service is the Service Control Manager for COM and DCOM servers.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(980),
                can_stop: false,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::reboot,
                depends_on_count: 0,
                dependents_running: 1,
                working_set_mb: 28,
                listening_ports: 1,
                exposure: ServiceExposure::wildcard,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k rpcss -p".into(),
                account: "NT AUTHORITY\\NetworkService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "EventLog".into(),
                display_name: "Windows Event Log".into(),
                description: "Manages system and structured operational event logs.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(1420),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 34,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k LocalServiceNetworkRestricted".into(),
                account: "NT AUTHORITY\\LocalService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "Dhcp".into(),
                display_name: "DHCP Client".into(),
                description: "Registers and updates IP addresses and DNS records for this host.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(1512),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 1,
                dependents_running: 0,
                working_set_mb: 18,
                listening_ports: 1,
                exposure: ServiceExposure::lan,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k LocalServiceNetworkRestricted".into(),
                account: "NT AUTHORITY\\LocalService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "Spooler".into(),
                display_name: "Print Spooler".into(),
                description: "Spools print jobs and handles interaction with the printer.".into(),
                status: ServiceStatus::down,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: None,
                can_stop: false,
                exit_code: 1067,
                exit_code_meaning: "ERROR_PROCESS_ABORTED: The process terminated unexpectedly".into(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 1,
                dependents_running: 0,
                working_set_mb: 0,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "C:\\Windows\\System32\\spoolsv.exe".into(),
                account: "LocalSystem".into(),
                caller_elevated: false,
            }),
        ];
        if let Some(k) = point_key {
            Ok(all
                .into_iter()
                .filter(|s| s.id.eq_ignore_ascii_case(k))
                .collect())
        } else {
            Ok(all)
        }
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Ok(vec![
            ServiceDependency {
                id: "dep-0".into(),
                service_id: "Dhcp".into(),
                target_id: "RpcSs".into(),
            },
            ServiceDependency {
                id: "dep-1".into(),
                service_id: "Spooler".into(),
                target_id: "RpcSs".into(),
            },
        ])
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Ok(vec![ProcessRecord::from_atom(RawProcessAtom {
            pid: 4242,
            parent_pid: 1000,
            name: "s2.exe".into(),
            working_set_mb: 12,
            private_mb: 8,
            threads: 4,
            exe_path: "E:\\repo\\github\\sylin-org\\s2\\target\\debug\\s2.exe".into(),
            host_total_dram_mb: 65_536,
        })])
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Ok(vec![
            SocketBinding::from_atom(RawSocketAtom {
                protocol: SocketProto::tcp,
                local_addr: "127.0.0.1".into(),
                port: 7722,
                state: SocketState::listen,
                pid: Some(4242),
                process_name: "s2.exe".into(),
            }),
            SocketBinding::from_atom(RawSocketAtom {
                protocol: SocketProto::tcp,
                local_addr: "0.0.0.0".into(),
                port: 5432,
                state: SocketState::listen,
                pid: Some(8800),
                process_name: "postgres.exe".into(),
            }),
        ])
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Ok(vec![
            MetricSample::new("cpu.total", "compute", 0.14, 14.0, 100.0, "%", "16C/32T active compute load"),
            MetricSample::new(
                "memory.dram",
                "memory",
                round_ratio(24_576, 65_536),
                24_576.0,
                65_536.0,
                "MiB",
                "Physical DRAM utilization",
            ),
            MetricSample::new(
                "gpu.vram",
                "gpu",
                round_ratio(4_096, 24_576),
                4_096.0,
                24_576.0,
                "MiB",
                "Primary GPU dedicated VRAM utilization",
            ),
        ])
    }

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        let svcs = self.services(Some(id))?;
        let Some(svc) = svcs.first() else {
            return Err(S2Error::NotFound {
                domain: "services".into(),
                id: id.to_owned(),
            });
        };
        let expected = verb.expected_post_state_label().to_owned();
        let pre_status = match verb {
            ServiceVerb::enable | ServiceVerb::disable => format!("{:?}", svc.start_mode),
            ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
                format!("{:?}", svc.status)
            }
        };
        let native_action = match verb {
            ServiceVerb::start => format!("sc.exe start {}", svc.id),
            ServiceVerb::stop => format!("sc.exe stop {}", svc.id),
            ServiceVerb::restart => format!("sc.exe stop {} && sc.exe start {}", svc.id, svc.id),
            ServiceVerb::enable => format!("sc.exe config {} start= auto", svc.id),
            ServiceVerb::disable => format!("sc.exe config {} start= disabled", svc.id),
        };
        let inspect_native = format!("sc.exe qc {}", svc.id);

        let blast_radius: Vec<String> = if matches!(
            verb,
            ServiceVerb::stop | ServiceVerb::restart | ServiceVerb::disable
        ) {
            let all_services = self.services(None)?;
            let deps = self.service_dependencies()?;
            let mut impacted: Vec<String> = deps
                .into_iter()
                .filter(|d| d.target_id.eq_ignore_ascii_case(&svc.id))
                .filter(|d| {
                    all_services.iter().any(|s| {
                        s.id.eq_ignore_ascii_case(&d.service_id) && s.status == ServiceStatus::up
                    })
                })
                .map(|d| d.service_id)
                .collect();
            impacted.sort();
            impacted.dedup();
            impacted
        } else {
            Vec::new()
        };
        let blast_radius_count = blast_radius.len();
        let blast_suffix = if blast_radius_count > 0 {
            format!(
                "; blast radius: {} running dependent(s) [{}]",
                blast_radius_count,
                blast_radius.join(", ")
            )
        } else {
            String::new()
        };

        if dry_run {
            return Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: svc.id.clone(),
                verb: verb.as_str().into(),
                dry_run: true,
                outcome: ReceiptOutcome::planned_dry_run,
                converged: false,
                backend: "fixture/win32-scm".into(),
                elevation_required: svc.elevation_required,
                pre_status: pre_status.clone(),
                post_status: pre_status,
                expected_status: expected,
                elapsed_ms: 0,
                blast_radius_count,
                blast_radius,
                horizontal_routes: Vec::new(),
                message: format!(
                    "Dry-run plan: would invoke Win32 SCM `{}` on `{}` ({}){}",
                    verb.as_str(),
                    svc.id,
                    if svc.elevation_required {
                        "requires administrator elevation"
                    } else {
                        "authorized under current token"
                    },
                    blast_suffix
                ),
                native_action,
                inspect_native,
            });
        }
        Ok(MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: false,
            outcome: ReceiptOutcome::elevation_required,
            converged: false,
            backend: "fixture/win32-scm".into(),
            elevation_required: true,
            pre_status: pre_status.clone(),
            post_status: pre_status,
            expected_status: expected,
            elapsed_ms: 1,
            blast_radius_count,
            blast_radius,
            horizontal_routes: Vec::new(),
            message: format!(
                "Caller is running with standard token; mutating Win32 SCM system services requires elevation.{blast_suffix}"
            ),
            native_action,
            inspect_native,
        })
    }
}

/// Deterministic 3-node LAN fixture fleet provider for Gear-1 mDNS `lan cards` and Gear-2 `lan/<target>` tests.
pub struct FixtureFleetProvider;

impl FixtureFleetProvider {
    pub fn sample_cards() -> Vec<MachineCard> {
        vec![
            MachineCard {
                id: "leo-desktop-01".into(),
                address: "192.168.1.10".into(),
                port: 7722,
                os: "windows".into(),
                distro: "Windows 11 Pro".into(),
                arch: "x86_64".into(),
                init: "scm".into(),
                mode: CardMode::Ro,
                cpu_brand: "AMD Ryzen 9 7950X".into(),
                cpu_cores: 16,
                cpu_threads: 32,
                dram_mb: 65_536,
                gpu: "NVIDIA GeForce RTX 4090".into(),
                vram_mb: 24_576,
                storage_gb: 2_048,
                storage_buses: "nvme,sata".into(),
                caps: "dxgi_vram,win32_scm,nt_process_info".into(),
                health: CardHealth::Ok,
                anomalies: 0,
                trust: CardTrust::Verified,
                https_url: "https://s2.leo-desktop-01.internal".into(),
            },
            MachineCard {
                id: "test-01".into(),
                address: "192.168.1.20".into(),
                port: 7722,
                os: "linux".into(),
                distro: "CachyOS".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "AMD Ryzen 7 7800X3D".into(),
                cpu_cores: 8,
                cpu_threads: 16,
                dram_mb: 32_768,
                gpu: "NVIDIA GeForce RTX 4060".into(),
                vram_mb: 8_192,
                storage_gb: 1_024,
                storage_buses: "nvme".into(),
                caps: "procfs,sysfs_pci_usb,drm_vram,nvidia_vram,systemd".into(),
                health: CardHealth::Attention,
                anomalies: 1,
                trust: CardTrust::Verified,
                https_url: "https://s2.test-01.internal".into(),
            },
            MachineCard {
                id: "stone-topaz-butte".into(),
                address: "192.168.1.30".into(),
                port: 7722,
                os: "linux".into(),
                distro: "Debian GNU/Linux 13".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "Intel Pentium Silver J5005".into(),
                cpu_cores: 4,
                cpu_threads: 4,
                dram_mb: 7_769,
                gpu: "Intel UHD Graphics 605".into(),
                vram_mb: 0,
                storage_gb: 256,
                storage_buses: "sata".into(),
                caps: "procfs,sysfs_pci_usb,systemd".into(),
                health: CardHealth::Ok,
                anomalies: 0,
                trust: CardTrust::Ambient,
                https_url: String::new(),
            },
        ]
    }
}

struct PeerFixtureAdapter {
    card: MachineCard,
}

impl PlatformAdapter for PeerFixtureAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: format!("fixture-peer/{}", self.card.os),
            os_family: self.card.os.clone(),
            arch: self.card.arch.clone(),
            caller_user: "s2".into(),
            elevation: ElevationLevel::standard,
            capabilities: self
                .card
                .caps
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        Ok(HostFacts {
            hostname: self.card.id.clone(),
            os_family: self.card.os.clone(),
            os_version: self.card.distro.clone(),
            kernel_build: "fixture".into(),
            arch: self.card.arch.clone(),
            cpu_brand: self.card.cpu_brand.clone(),
            physical_cores: self.card.cpu_cores as u32,
            logical_cpus: self.card.cpu_threads as u32,
            cpu_usage_ratio: 0.12,
            uptime_secs: 43_200,
        })
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        let dram_used = self.card.dram_mb / 3;
        let mut pools = vec![MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "dram-system".into(),
            name: "System Physical DRAM".into(),
            medium: MemoryMedium::dram,
            adapter: "system".into(),
            total_mb: self.card.dram_mb,
            used_mb: dram_used,
            available_mb: self.card.dram_mb.saturating_sub(dram_used),
        })];
        if self.card.vram_mb > 0 {
            let vram_used = self.card.vram_mb / 4;
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "vram-gpu-0".into(),
                name: format!("{} Dedicated VRAM", self.card.gpu),
                medium: MemoryMedium::vram,
                adapter: self.card.gpu.clone(),
                total_mb: self.card.vram_mb,
                used_mb: vram_used,
                available_mb: self.card.vram_mb.saturating_sub(vram_used),
            }));
        }
        Ok(pools)
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        let total_mb = self.card.storage_gb * 1024;
        let bus = if self.card.storage_buses.contains("nvme") {
            BusFamily::nvme
        } else {
            BusFamily::sata
        };
        Ok(vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: if self.card.os == "windows" {
                "c".into()
            } else {
                "root".into()
            },
            mount: if self.card.os == "windows" {
                "C:\\".into()
            } else {
                "/".into()
            },
            label: "System".into(),
            filesystem: if self.card.os == "windows" {
                "NTFS".into()
            } else {
                "ext4".into()
            },
            bus,
            removable: false,
            readonly: false,
            total_mb,
            available_mb: total_mb / 2,
        })])
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        let mut devs = Vec::new();
        let mut exports = Vec::new();
        if self.card.gpu != "none" {
            devs.push(DeviceRecord::from_atom(RawDeviceAtom {
                id: "gpu-0".into(),
                parent_id: None,
                name: self.card.gpu.clone(),
                class: DeviceClass::gpu,
                vendor: self
                    .card
                    .gpu
                    .split_whitespace()
                    .next()
                    .unwrap_or("GPU")
                    .to_owned(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(32_000),
                max_mbps: Some(32_000),
                link_detail: Some("PCIe Gen4 x16".into()),
                vram_mb: (self.card.vram_mb > 0).then_some(self.card.vram_mb),
                driver_service: None,
                driver_version: None,
                driver_date: None,
                export_target: (self.card.vram_mb > 0).then(|| "memory/vram-gpu-0".into()),
                native_instance_id: "PCI\\GPU0".into(),
            }));
            if self.card.vram_mb > 0 {
                exports.push(DeviceExport {
                    id: "exp-0".into(),
                    device_id: "gpu-0".into(),
                    domain: "memory".into(),
                    target_id: "vram-gpu-0".into(),
                });
            }
        }
        Ok((devs, exports))
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let mut rows = vec![ServiceRecord::from_atom(RawServiceAtom {
            id: "s2d".into(),
            display_name: "S2 Agent".into(),
            description: "System Substrate daemon".into(),
            status: ServiceStatus::up,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::own_process,
            pid: Some(1000),
            can_stop: true,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: 0,
            dependents_running: 0,
            working_set_mb: 16,
            listening_ports: 1,
            exposure: ServiceExposure::lan,
            binary_path: "s2".into(),
            account: "s2".into(),
            caller_elevated: false,
        })];
        if self.card.anomalies > 0 {
            rows.push(ServiceRecord::from_atom(RawServiceAtom {
                id: "backupd".into(),
                display_name: "Backup Daemon".into(),
                description: "Scheduled backup runner".into(),
                status: ServiceStatus::down,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: None,
                can_stop: false,
                exit_code: 1,
                exit_code_meaning: "Generic error (exit status 1)".into(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 0,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "/usr/bin/backupd".into(),
                account: "root".into(),
                caller_elevated: false,
            }));
        }
        if let Some(k) = point_key {
            rows.retain(|r| r.id.eq_ignore_ascii_case(k));
        }
        Ok(rows)
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Ok(vec![ProcessRecord::from_atom(RawProcessAtom {
            pid: 1000,
            parent_pid: 1,
            name: "s2".into(),
            working_set_mb: 16,
            private_mb: 12,
            threads: 4,
            exe_path: "/usr/bin/s2".into(),
            host_total_dram_mb: self.card.dram_mb,
        })])
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Ok(vec![SocketBinding::from_atom(RawSocketAtom {
            protocol: SocketProto::tcp,
            local_addr: self.card.address.clone(),
            port: self.card.port,
            state: SocketState::listen,
            pid: Some(1000),
            process_name: "s2".into(),
        })])
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Ok(vec![MetricSample::new(
            "cpu.total",
            "compute",
            0.12,
            12.0,
            100.0,
            "%",
            "Peer CPU load",
        )])
    }

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        Err(S2Error::Adapter(format!(
            "simulated peer `{}` is read-only ({} {}, dry_run={dry_run})",
            self.card.id,
            verb.as_str(),
            id
        )))
    }
}

impl FleetProvider for FixtureFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        Ok(Self::sample_cards())
    }

    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
        if cmd.trim().eq_ignore_ascii_case("card") || cmd.trim().eq_ignore_ascii_case("this card") {
            return Ok(S2Response::Card(peer.clone()));
        }
        let peer_engine = crate::S2Engine::new(Arc::new(PeerFixtureAdapter { card: peer.clone() }));
        peer_engine.execute_str(cmd)
    }
}
