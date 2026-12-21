#![forbid(unsafe_code)]

mod cmd;
pub mod devices;
pub mod host;
pub mod identity;
pub mod memory;
pub mod metrics;
pub mod namespaces;
pub mod processes;
pub mod services;
pub mod setup;
pub mod sockets;
pub mod storage;

use host::CpuTimeSample;
use namespaces::{CachedProbe, FreeBsdNamespaceProbe, TtyAppearanceState};
use s2_engine::{HostFacts, PlatformAdapter, S2Error};
use s2_spec::{
    AdapterInfo, AudioDeviceRecord, DeviceExport, DeviceRecord, MemoryPool, MetricSample,
    MutationReceipt, NamespaceDescriptor, NamespacePath, NamespaceReadReport, NamespaceReceipt,
    ProcessRecord, ServiceDependency, ServiceRecord, ServiceVerb, SetupReport, SocketBinding,
    StorageVolume,
};
use std::sync::Mutex;
use std::time::Instant;

/// Native `#![forbid(unsafe_code)]` FreeBSD adapter backed by `sysctl`, ZFS ARC & pool dedup,
/// `geom`, `pciconf`, `ifconfig`, `rc.d`, `ps`, `sockstat`, and OSS `/dev/sndstat` + `mixer`.
pub struct FreeBsdAdapter {
    cpu_sample: Mutex<Option<CpuTimeSample>>,
    ns_cache: Mutex<Option<CachedProbe>>,
    tty_appearance: Mutex<TtyAppearanceState>,
}

impl FreeBsdAdapter {
    /// Creates a live FreeBSD adapter with passive, on-demand capability probing.
    pub fn new() -> Self {
        Self {
            cpu_sample: Mutex::new(None),
            ns_cache: Mutex::new(None),
            tty_appearance: Mutex::new(TtyAppearanceState::default()),
        }
    }

    /// Creates a FreeBSD adapter pinned to an explicit [`FreeBsdNamespaceProbe`]
    /// (useful in cross-platform unit tests and deterministic fixtures).
    pub fn with_namespace_probe(probe: FreeBsdNamespaceProbe) -> Self {
        Self {
            cpu_sample: Mutex::new(None),
            ns_cache: Mutex::new(Some(CachedProbe {
                probe,
                pinned: true,
                captured_at: Instant::now(),
            })),
            tty_appearance: Mutex::new(TtyAppearanceState::default()),
        }
    }

    fn host_label(&self) -> String {
        self.host_facts()
            .map(|f| f.hostname)
            .unwrap_or_else(|_| self.info().adapter_id)
    }
}

impl Default for FreeBsdAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformAdapter for FreeBsdAdapter {
    fn info(&self) -> AdapterInfo {
        identity::read_adapter_info()
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        host::read_host_facts(&self.cpu_sample)
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        memory::read_memory_pools()
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        storage::read_storage_volumes()
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        devices::read_devices()
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::read_services(point_key, elevated)
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        services::read_service_dependencies()
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        processes::read_processes()
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        sockets::read_sockets()
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        let facts = self.host_facts()?;
        let mem = self.memory_pools()?;
        let stor = self.storage_volumes().unwrap_or_default();
        Ok(metrics::build_metrics(&facts, &mem, &stor))
    }

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::execute_service_verb(id, verb, dry_run, elevated)
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        namespaces::namespace_capabilities(&self.ns_cache)
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        _mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        let host = self.host_label();
        namespaces::namespace_get(&self.ns_cache, &self.tty_appearance, &host, path)
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        let host = self.host_label();
        namespaces::namespace_audio_devices(&self.ns_cache, &host)
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        _blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let host = self.host_label();
        namespaces::namespace_set(&self.ns_cache, &self.tty_appearance, &host, path, args, dry_run)
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let host = self.host_label();
        namespaces::namespace_run(&self.ns_cache, &host, path, args, dry_run)
    }

    fn setup_check(&self) -> Result<SetupReport, S2Error> {
        let info = self.info();
        let facts = self.host_facts()?;
        Ok(setup::collect_freebsd_setup(&info, &facts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freebsd_adapter_implements_platform_adapter_and_cold_info() {
        let adapter = FreeBsdAdapter::with_namespace_probe(FreeBsdNamespaceProbe::with_oss_audio());
        let dyn_ref: &dyn PlatformAdapter = &adapter;
        let info = dyn_ref.info();
        assert_eq!(info.adapter_id, "freebsd/sysctl+zfs+rcd");
        assert_eq!(info.os_family, "freebsd");
        assert!(info.capabilities.iter().any(|c| c == "sysctl"));
        assert!(info.capabilities.iter().any(|c| c == "zfs_arc"));
        assert!(info.capabilities.iter().any(|c| c == "zfs_pool_dedup"));
        assert!(info.capabilities.iter().any(|c| c == "oss_mixer"));

        let caps = dyn_ref.namespace_capabilities();
        assert!(caps.iter().any(|c| c.namespace == "system.audio.volume"));
        assert!(caps.iter().any(|c| c.namespace == "system.clock"));
        assert!(caps.iter().any(|c| c.namespace == "system.events"));
    }

    #[test]
    fn freebsd_adapter_headless_probe_omits_audio_honestly() {
        let adapter =
            FreeBsdAdapter::with_namespace_probe(FreeBsdNamespaceProbe::headless_no_audio());
        let dyn_ref: &dyn PlatformAdapter = &adapter;
        let caps = dyn_ref.namespace_capabilities();
        assert!(!caps.iter().any(|c| c.namespace.starts_with("system.audio")));
        assert!(caps.iter().any(|c| c.namespace == "system.clock.utc"));
    }
}
