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
    ProcessRecord, ServiceRecord, ServiceVerb, SocketBinding, StorageVolume,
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
