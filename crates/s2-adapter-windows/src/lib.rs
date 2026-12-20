//! Native Windows OS adapter for S².
//!
//! Uses direct Win32, DXGI 1.4, SetupAPI/CfgMgr32, IP Helper, Toolhelp32, and Service Control
//! Manager APIs via the `windows` crate — zero PowerShell/WMIC/cmd subprocess spawning.

#[cfg(windows)]
mod devices;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod identity;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod metrics;
#[cfg(windows)]
mod processes;
#[cfg(windows)]
mod services;
#[cfg(windows)]
mod sockets;
#[cfg(windows)]
mod storage;
#[cfg(windows)]
mod win32_util;

use s2_engine::{HostFacts, PlatformAdapter, S2Error};
use s2_spec::{
    AdapterInfo, DeviceExport, DeviceRecord, MemoryPool, MetricSample, MutationReceipt,
    ProcessRecord, ServiceDependency, ServiceRecord, ServiceVerb, SocketBinding, StorageVolume,
};
use std::time::Duration;

/// Native Windows implementation of [`PlatformAdapter`].
#[derive(Default)]
pub struct WindowsAdapter {
    #[cfg(windows)]
    cpu_sampler: host::CpuSampler,
}

impl WindowsAdapter {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(windows)]
impl PlatformAdapter for WindowsAdapter {
    fn info(&self) -> AdapterInfo {
        identity::adapter_info()
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        host::collect_host_facts(&self.cpu_sampler)
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        memory::collect_memory_pools()
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        storage::collect_storage_volumes()
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        devices::collect_devices()
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let elevated = identity::is_process_token_elevated();
        services::collect_services(point_key, elevated)
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        services::collect_service_dependencies()
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        processes::collect_processes()
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        sockets::collect_sockets()
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        metrics::collect_metrics(&self.cpu_sampler)
    }

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        services::execute_service_verb(id, verb, dry_run, elevated)
    }

    fn wait_service_event(&self, timeout: Duration) -> bool {
        services::wait_scm_event(timeout)
    }
}

#[cfg(not(windows))]
impl PlatformAdapter for WindowsAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: "windows/unavailable".into(),
            os_family: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            caller_user: std::env::var("USER").unwrap_or_else(|_| "unknown".into()),
            elevation: s2_spec::ElevationLevel::standard,
            capabilities: Vec::new(),
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn services(&self, _point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn service_verb(
        &self,
        _id: &str,
        _verb: ServiceVerb,
        _dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use s2_spec::{DeviceClass, MemoryMedium, ReceiptOutcome};
    use std::net::Ipv4Addr;

    #[test]
    fn live_info_is_cold_and_valid() {
        let adapter = WindowsAdapter::new();
        let info = adapter.info();
        assert_eq!(info.adapter_id, "windows/win32+dxgi+scm");
        assert_eq!(info.os_family, "windows");
        assert!(!info.arch.is_empty());
        assert!(!info.caller_user.is_empty());
        assert!(info.capabilities.contains(&"dxgi_vram".to_string()));
        assert!(info.capabilities.contains(&"pdh_gpu_memory".to_string()));
        assert!(info.capabilities.contains(&"win32_scm".to_string()));
        assert!(info.capabilities.contains(&"win32_scm_notify".to_string()));
        assert!(info.capabilities.contains(&"setupapi_cfgmgr32".to_string()));
        assert!(info.capabilities.contains(&"iphelper_sockets".to_string()));
        assert!(info.capabilities.contains(&"ntfs_vss".to_string()));
    }

    #[test]
    fn live_host_facts_valid_and_cached_cpu() {
        let adapter = WindowsAdapter::new();
        let facts = adapter.host_facts().expect("host_facts");
        assert!(!facts.hostname.is_empty());
        assert_eq!(facts.os_family, "windows");
        assert!(!facts.os_version.is_empty());
        assert!(!facts.kernel_build.is_empty());
        assert!(!facts.cpu_brand.is_empty());
        assert!(facts.physical_cores > 0);
        assert!(facts.logical_cpus >= facts.physical_cores);
        assert!((0.0..=1.0).contains(&facts.cpu_usage_ratio));
        assert!(facts.uptime_secs > 0);

        // Second call should reuse cached sample quickly without sleeping 120ms.
        let t0 = std::time::Instant::now();
        let facts2 = adapter.host_facts().expect("host_facts second");
        assert!(t0.elapsed() < Duration::from_millis(80));
        assert!((0.0..=1.0).contains(&facts2.cpu_usage_ratio));
    }

    #[test]
    fn live_memory_pools_dram_commit_and_dxgi() {
        let adapter = WindowsAdapter::new();
        let pools = adapter.memory_pools().expect("memory_pools");
        let dram = pools
            .iter()
            .find(|p| p.id == "dram-system" && p.medium == MemoryMedium::dram)
            .expect("dram-system pool");
        assert!(dram.total_mb > 0);
        assert!(dram.available_mb <= dram.total_mb);

        let commit = pools
            .iter()
            .find(|p| p.id == "commit-system" && p.medium == MemoryMedium::commit)
            .expect("commit-system pool");
        assert!(commit.total_mb >= dram.total_mb);

        // If any hardware GPU DXGI pool is present, validate its structure.
        for pool in pools
            .iter()
            .filter(|p| matches!(p.medium, MemoryMedium::vram | MemoryMedium::shared_gpu))
        {
            assert!(pool.total_mb > 0);
            assert_eq!(
                pool.used_mb + pool.available_mb,
                pool.total_mb,
                "expected used_mb + available_mb == total_mb for {}",
                pool.id
            );
            if pool.medium == MemoryMedium::vram {
                assert!(pool.id.starts_with("vram-gpu-"));
                assert!(pool.dedicated);
            }
        }
    }

    #[test]
    fn live_storage_volumes_contains_c_drive() {
        let adapter = WindowsAdapter::new();
        let vols = adapter.storage_volumes().expect("storage_volumes");
        assert!(!vols.is_empty());
        let c = vols
            .iter()
            .find(|v| v.mount.eq_ignore_ascii_case("C:\\"))
            .expect("C:\\ volume");
        assert_eq!(c.id, "c");
        assert!(c.total_mb > 0);
        assert!(!c.filesystem.is_empty());
    }

    #[test]
    fn live_devices_and_gpu_exports() {
        let adapter = WindowsAdapter::new();
        let (devs, exports) = adapter.devices().expect("devices");
        assert!(!devs.is_empty());
        for gpu in devs.iter().filter(|d| d.class == DeviceClass::gpu && d.id.starts_with("gpu-")) {
            assert!(gpu.export_target.is_some());
            assert!(exports.iter().any(|e| e.device_id == gpu.id && e.domain == "memory"));
        }

        // Deep devices verification: storage exports, driver versions, link details, parent links
        assert!(
            exports.iter().any(|e| e.domain == "storage"),
            "expected at least one physical disk -> storage volume export"
        );
        assert!(
            devs.iter().any(|d| d.driver_version.is_some()),
            "expected driver_version populated via SetupDiGetDevicePropertyW"
        );
        assert!(
            devs.iter().any(|d| d.link_detail.is_some()),
            "expected PCIe/NIC/USB link_detail populated"
        );
    }

    #[test]
    fn live_services_kernel_driver_resolution() {
        let adapter = WindowsAdapter::new();
        // `stornvme` or `BTHUSB` or `disk` are standard kernel drivers present on Windows hosts.
        let mut resolved = None;
        for candidate in ["stornvme", "BTHUSB", "disk", "Ntfs"] {
            let rows = adapter.services(Some(candidate)).expect("driver lookup");
            if let Some(drv) = rows.into_iter().next() {
                resolved = Some(drv);
                break;
            }
        }
        let drv = resolved.expect("expected at least one kernel/fs driver to resolve in O(1)");
        assert!(
            matches!(
                drv.service_kind,
                s2_spec::ServiceKind::kernel_driver | s2_spec::ServiceKind::fs_driver
            ),
            "expected kernel_driver or fs_driver, got {:?}",
            drv.service_kind
        );
    }

    #[test]
    fn live_service_dependencies_targets_rpcss() {
        let adapter = WindowsAdapter::new();
        let deps = adapter.service_dependencies().expect("service_dependencies");
        assert!(!deps.is_empty(), "expected non-empty Windows SCM dependency graph");
        assert!(
            deps.iter().any(|d| d.target_id.eq_ignore_ascii_case("RpcSs")),
            "expected real services depending on RpcSs"
        );
    }

    #[test]
    fn live_service_verb_rpcss_stop_reports_blast_radius() {
        let adapter = WindowsAdapter::new();
        let receipt = adapter
            .service_verb("RpcSs", ServiceVerb::stop, true)
            .expect("RpcSs stop dry-run");
        assert!(receipt.dry_run);
        assert_eq!(receipt.outcome, ReceiptOutcome::planned_dry_run);
        assert!(
            receipt.blast_radius_count > 0,
            "expected RpcSs stop dry-run to report running dependents in blast_radius"
        );
        assert_eq!(receipt.blast_radius.len(), receipt.blast_radius_count);
    }

    #[test]
    fn live_service_verb_spooler_disable_dry_run() {
        let adapter = WindowsAdapter::new();
        let receipt = adapter
            .service_verb("Spooler", ServiceVerb::disable, true)
            .expect("Spooler disable dry-run");
        assert!(receipt.dry_run);
        assert_eq!(receipt.outcome, ReceiptOutcome::planned_dry_run);
        assert_eq!(receipt.verb, "disable");
        assert_eq!(receipt.expected_status, "disabled");
        assert_eq!(receipt.native_action, "sc.exe config Spooler start= disabled");
    }

    #[test]
    fn unit_decode_win32_error_and_nic_rated_inference() {
        assert!(services::decode_win32_error(0).is_empty());
        let msg50 = services::decode_win32_error(50);
        assert!(
            !msg50.is_empty(),
            "expected FormatMessageW to decode Win32 error 50"
        );
        assert_eq!(
            devices::infer_nic_rated_mbps("Realtek Gaming 2.5GbE Family Controller"),
            Some(2_500)
        );
        assert_eq!(
            devices::infer_nic_rated_mbps("Intel(R) Ethernet Controller X550 10GbE"),
            Some(10_000)
        );
        assert_eq!(
            devices::infer_nic_rated_mbps("Intel(R) I211 Gigabit Network Connection"),
            Some(1_000)
        );
    }

    #[test]
    fn parse_pdh_gpu_luid_instance() {
        // Windows PDH formats `\GPU Adapter Memory(*)` as `luid_0x{HighPart}_0x{LowPart}_phys_{n}`.
        assert_eq!(
            memory::parse_pdh_gpu_luid_instance("luid_0x00000000_0x00012e66_phys_0"),
            Some((0x0001_2e66, 0))
        );
        assert_eq!(
            memory::parse_pdh_gpu_luid_instance("LUID_0x00000001_0xDEADBEEF_PHYS_1"),
            Some((0xDEAD_BEEF, 1))
        );
        assert_eq!(
            memory::parse_pdh_gpu_luid_instance("luid_0xffffffff_0x00000042_phys_0"),
            Some((0x0000_0042, -1))
        );
        assert_eq!(memory::parse_pdh_gpu_luid_instance("_Total"), None);
        assert_eq!(
            memory::parse_pdh_gpu_luid_instance("luid_0x00000000_0x00012e66_eng_0"),
            None
        );
        assert_eq!(
            memory::parse_pdh_gpu_luid_instance("luid_0x00000000_0xZZZZ_phys_0"),
            None
        );
    }

    #[test]
    fn decode_usb_link_info_superspeed_v2_flags() {
        // Windows SDK `usbioctl.h` USB_NODE_CONNECTION_INFORMATION_EX_V2_FLAGS:
        //   bit 0 (0x01) = DeviceIsOperatingAtSuperSpeedOrHigher
        //   bit 1 (0x02) = DeviceIsSuperSpeedCapableOrHigher
        //   bit 2 (0x04) = DeviceIsOperatingAtSuperSpeedPlusOrHigher
        //   bit 3 (0x08) = DeviceIsSuperSpeedPlusCapableOrHigher
        //
        // Case 1: SuperSpeed active (Flags=0x03) even when legacy EX `conn.Speed` reports High-Speed (2).
        let ss_active = devices::decode_usb_link_info(2, 0x0300, false, 0x03)
            .expect("SuperSpeed active");
        assert_eq!(ss_active.speed_mbps, 5_000);
        assert_eq!(ss_active.max_mbps, Some(5_000));
        assert!(ss_active.speed_mbps >= ss_active.max_mbps.unwrap());
        assert_eq!(ss_active.link_detail, "USB 3.0 SuperSpeed (5000 Mbps)");

        // Case 2: SuperSpeed capable but operating at USB 2.0 High-Speed (Flags=0x02, bit 0 clear).
        let ss_bottlenecked = devices::decode_usb_link_info(2, 0x0210, false, 0x02)
            .expect("SuperSpeed bottlenecked on USB 2.0");
        assert_eq!(ss_bottlenecked.speed_mbps, 480);
        assert_eq!(ss_bottlenecked.max_mbps, Some(5_000));
        assert!(ss_bottlenecked.speed_mbps < ss_bottlenecked.max_mbps.unwrap());
        assert_eq!(
            ss_bottlenecked.link_detail,
            "USB 2.0 High-Speed (480 / 5000 Mbps)"
        );

        // Case 3: SuperSpeedPlus active (Flags=0x0F) even when legacy EX `conn.Speed == 2`.
        let ssp_active = devices::decode_usb_link_info(2, 0x0310, false, 0x0F)
            .expect("SuperSpeedPlus active");
        assert_eq!(ssp_active.speed_mbps, 10_000);
        assert_eq!(ssp_active.max_mbps, Some(10_000));
        assert_eq!(ssp_active.link_detail, "USB 3.1 SuperSpeed+ (10000 Mbps)");

        // Case 4: SuperSpeedPlus capable but operating at SuperSpeed 5 Gbps (Flags=0x0B).
        let ssp_bottlenecked = devices::decode_usb_link_info(2, 0x0310, false, 0x0B)
            .expect("SuperSpeedPlus running at 5 Gbps");
        assert_eq!(ssp_bottlenecked.speed_mbps, 5_000);
        assert_eq!(ssp_bottlenecked.max_mbps, Some(10_000));
        assert_eq!(
            ssp_bottlenecked.link_detail,
            "USB 3.0 SuperSpeed (5000 / 10000 Mbps)"
        );

        // Case 5: Ordinary USB 2.0 peripheral (Flags=0x00, bcdUSB=0x0200).
        let usb2 = devices::decode_usb_link_info(2, 0x0200, false, 0x00)
            .expect("USB 2.0 peripheral");
        assert_eq!(usb2.speed_mbps, 480);
        assert_eq!(usb2.max_mbps, Some(480));
        assert_eq!(usb2.link_detail, "USB 2.0 High-Speed (480 Mbps)");
    }

    #[test]
    fn live_services_o1_lookup_and_full_enumeration() {
        let adapter = WindowsAdapter::new();
        let one = adapter
            .services(Some("EventLog"))
            .expect("services(Some(EventLog))");
        assert_eq!(one.len(), 1);
        let ev = &one[0];
        assert!(ev.id.eq_ignore_ascii_case("EventLog"));
        assert!(!ev.description.trim().is_empty());

        let all = adapter.services(None).expect("services(None)");
        assert!(all.len() > 20, "expected >20 Win32 services, got {}", all.len());
    }

    #[test]
    fn live_processes_contains_current_pid() {
        let adapter = WindowsAdapter::new();
        let procs = adapter.processes().expect("processes");
        let my_pid = std::process::id() as u64;
        let me = procs
            .iter()
            .find(|p| p.id == my_pid)
            .expect("current test process in snapshot");
        assert!(!me.name.is_empty());
        assert!(me.threads > 0);
    }

    #[test]
    fn live_sockets_and_byte_order_decoding() {
        // Verify Win32 network byte order decoding helpers
        assert_eq!(
            sockets::decode_win32_ipv4(u32::from_ne_bytes([127, 0, 0, 1])),
            Ipv4Addr::LOCALHOST
        );
        assert_eq!(
            sockets::decode_win32_port(u16::to_be(443) as u32),
            443
        );

        let adapter = WindowsAdapter::new();
        let socks = adapter.sockets().expect("sockets");
        assert!(!socks.is_empty(), "expected active listening/bound sockets on Windows host");
    }

    #[test]
    fn live_metrics_normalized() {
        let adapter = WindowsAdapter::new();
        let metrics = adapter.metrics().expect("metrics");
        assert!(metrics.iter().any(|m| m.id == "cpu.total"));
        assert!(metrics.iter().any(|m| m.id == "memory.dram"));
        assert!(metrics.iter().any(|m| m.id == "storage.peak"));
        for m in &metrics {
            assert!((0.0..=1.0).contains(&m.utilization_ratio));
        }
    }

    #[test]
    fn live_service_verb_dry_run_is_safe() {
        let adapter = WindowsAdapter::new();
        let receipt = adapter
            .service_verb("EventLog", ServiceVerb::restart, true)
            .expect("dry-run receipt");
        assert!(receipt.dry_run);
        assert_eq!(receipt.outcome, ReceiptOutcome::planned_dry_run);
        assert_eq!(receipt.backend, "windows/win32-scm");
        assert_eq!(receipt.verb, "restart");
        assert_eq!(receipt.expected_status, "up");
        assert_eq!(
            receipt.native_action,
            "sc.exe stop EventLog && sc.exe start EventLog"
        );
        assert_eq!(receipt.inspect_native, "sc.exe qc EventLog");
    }

    #[test]
    fn live_wait_service_event_respects_timeout() {
        let adapter = WindowsAdapter::new();
        let t0 = std::time::Instant::now();
        let _woke = adapter.wait_service_event(Duration::from_millis(30));
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn live_service_verb_not_found_returns_err() {
        let adapter = WindowsAdapter::new();
        let err = adapter
            .service_verb("__s2_nonexistent_service_9999__", ServiceVerb::start, true)
            .expect_err("expected NotFound");
        assert!(matches!(err, S2Error::NotFound { .. }));
    }

    #[test]
    fn live_privileged_service_eventlog_and_sata_parent_linkage() {
        let adapter = WindowsAdapter::new();

        // 1. Non-admin NtQuerySystemInformation working set for privileged LocalService/LocalSystem processes.
        let ev_rows = adapter
            .services(Some("EventLog"))
            .expect("services(Some(EventLog))");
        assert_eq!(ev_rows.len(), 1);
        let ev = &ev_rows[0];
        assert!(
            ev.pid.is_some(),
            "expected EventLog to have an active hosting PID"
        );
        assert!(
            ev.working_set_mb > 0,
            "expected EventLog working_set_mb > 0 under standard token via NtQuerySystemInformation, got {}",
            ev.working_set_mb
        );

        let procs = adapter.processes().expect("processes");
        let ev_pid = ev.pid.expect("EventLog pid");
        let ev_proc = procs
            .iter()
            .find(|p| p.id == ev_pid)
            .expect("EventLog host process in NtQuerySystemInformation snapshot");
        assert!(
            ev_proc.working_set_mb > 0,
            "expected EventLog host svchost.exe (pid {ev_pid}) working_set_mb > 0"
        );
        assert!(
            ev_proc.private_mb > 0,
            "expected EventLog host svchost.exe (pid {ev_pid}) private_mb > 0"
        );

        // 2. SATA/AHCI controller (`HDC` SetupAPI class) included & linked as parent of SATA disks.
        let (devs, _) = adapter.devices().expect("devices");
        let ahci_controllers: Vec<&DeviceRecord> = devs
            .iter()
            .filter(|d| {
                d.class == DeviceClass::storage
                    && (d.name.to_ascii_lowercase().contains("ahci")
                        || d.name.to_ascii_lowercase().contains("sata"))
                    && d.native_instance_id.to_ascii_uppercase().starts_with("PCI\\")
            })
            .collect();

        if let Some(evo) = devs
            .iter()
            .find(|d| d.name.to_ascii_lowercase().contains("860 evo"))
        {
            assert!(
                !ahci_controllers.is_empty(),
                "expected at least one PCI SATA/AHCI controller in devices() for {}",
                evo.name
            );
            let parent_id = evo.parent_id.as_deref().unwrap_or_else(|| {
                panic!(
                    "expected {} ({}) to resolve parent_id to a SATA/AHCI controller",
                    evo.id, evo.name
                )
            });
            assert!(
                devs.iter()
                    .any(|d| d.id == parent_id && d.class == DeviceClass::storage),
                "expected parent_id `{parent_id}` of {} to exist as a storage controller",
                evo.id
            );
        } else if !ahci_controllers.is_empty() {
            for sata_disk in devs.iter().filter(|d| {
                d.class == DeviceClass::storage
                    && d.bus.family == s2_spec::BusFamily::sata
                    && !d.native_instance_id.to_ascii_uppercase().starts_with("PCI\\")
            }) {
                assert!(
                    sata_disk.parent_id.is_some(),
                    "expected SATA disk {} ({}) to link to its AHCI parent controller",
                    sata_disk.id,
                    sata_disk.name
                );
            }
        }
    }

    #[test]
    fn live_assemble_this_rollup_end_to_end() {
        let adapter = WindowsAdapter::new();
        let rollup = s2_engine::assemble_this_rollup(&adapter).expect("assemble_this_rollup");
        assert_eq!(rollup.target, "this");
        assert!(!rollup.hostname.is_empty());
        assert!(rollup.dram_total_mb > 0);
        assert!(rollup.storage_volumes >= 1);
        assert!(rollup.services_total > 20);
        assert!(rollup.processes_total > 5);
    }
}
