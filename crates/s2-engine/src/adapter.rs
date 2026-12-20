use s2_spec::{
    AdapterInfo, AnomalyFinding, AnomalySeverity, BusFamily, DeviceClass, DeviceExport,
    DeviceRecord, DoctorReport, ElevationLevel, MemoryMedium, MemoryPool, MetricSample,
    MutationReceipt, PortForm, ProcessRecord, RawDeviceAtom, RawMemoryPoolAtom, RawProcessAtom,
    RawServiceAtom, RawSocketAtom, RawStorageVolumeAtom, ReceiptOutcome, ServiceDependency,
    ServiceExposure, ServiceKind, ServiceRecord, ServiceRecoveryAction, ServiceStartMode,
    ServiceStatus, ServiceVerb, SocketBinding, SocketProto, SocketState, StorageVolume,
    ThisRollup, round_ratio,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;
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

    #[error("unknown domain `{requested}` — available domains: this, doctor, memory, storage, devices, services, processes, sockets, metrics (try `s2 describe`)")]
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
                findings.push(AnomalyFinding {
                    code: v.code,
                    severity: if row.usage_ratio >= 0.95 {
                        AnomalySeverity::critical
                    } else {
                        AnomalySeverity::warning
                    },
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
                    inspect_cmd: format!("s2 this memory {}", row.id),
                });
            }
        }
    }

    if let Ok(st_violations) = storage.audit(&StorageVolume::policy()).run() {
        for (row, violations) in st_violations {
            for v in violations {
                findings.push(AnomalyFinding {
                    code: v.code,
                    severity: if row.usage_ratio >= 0.97 {
                        AnomalySeverity::critical
                    } else {
                        AnomalySeverity::warning
                    },
                    domain: "storage".into(),
                    entity_id: row.id.clone(),
                    summary: format!(
                        "Volume `{}` ({}) is {:.1}% full ({} MiB free)",
                        row.mount,
                        row.filesystem,
                        row.usage_ratio * 100.0,
                        row.available_mb
                    ),
                    inspect_cmd: format!("s2 this storage {}", row.id),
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
                        severity: AnomalySeverity::warning,
                        domain: "devices".into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Device `{}` has degraded driver binding (Win32 problem_code={}: {})",
                            row.name, row.problem_code, row.problem_reason
                        ),
                        inspect_cmd: format!("s2 this devices where id={}", row.id),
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
                        severity: AnomalySeverity::warning,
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
                        inspect_cmd: "s2 this devices where bus.bottlenecked".into(),
                    });
                }
            }
        }
    }

    if let Ok(sock_violations) = sockets.audit(&SocketBinding::policy()).run() {
        for (row, violations) in sock_violations {
            for v in violations {
                findings.push(AnomalyFinding {
                    code: v.code,
                    severity: AnomalySeverity::warning,
                    domain: "sockets".into(),
                    entity_id: row.id.clone(),
                    summary: format!(
                        "Sensitive port {}/{:?} ({}, pid {}) is exposed on {:?} ({})",
                        row.port, row.protocol, row.process_name, row.pid, row.exposure, row.local_addr
                    ),
                    inspect_cmd: format!("s2 this sockets where port={}", row.port),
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
                    severity: AnomalySeverity::warning,
                    domain: "services".into(),
                    entity_id: row.id.clone(),
                    summary: format!(
                        "Autostart service `{}` ({}) is down with non-zero exit_code={}{}",
                        row.id, row.display_name, row.exit_code, meaning_suffix
                    ),
                    inspect_cmd: format!("s2 this service {}", row.id),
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
    let gpu_primary = gpus.first().map(|g| g.name.clone());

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
                pid: 4242,
                process_name: "s2.exe".into(),
            }),
            SocketBinding::from_atom(RawSocketAtom {
                protocol: SocketProto::tcp,
                local_addr: "0.0.0.0".into(),
                port: 5432,
                state: SocketState::listen,
                pid: 8800,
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
            message: format!(
                "Caller is running with standard token; mutating Win32 SCM system services requires elevation.{blast_suffix}"
            ),
            native_action,
            inspect_native,
        })
    }
}
