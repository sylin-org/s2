#![forbid(unsafe_code)]

pub mod devices;
pub mod host;
pub mod identity;
pub mod memory;
pub mod metrics;
pub mod processes;
pub mod services;
pub mod sockets;
pub mod storage;

pub use identity::InitSystem;

use host::CpuStatSample;
use s2_engine::{HostFacts, PlatformAdapter, S2Error};
use s2_spec::{
    AdapterInfo, DeviceExport, DeviceRecord, MemoryPool, MetricSample, MutationReceipt,
    ProcessRecord, ServiceDependency, ServiceRecord, ServiceVerb, SocketBinding, StorageVolume,
};
use std::sync::Mutex;

/// Native `#![forbid(unsafe_code)]` Linux adapter backed by `/proc`, `/sys` (PCI/USB/DRM/net/block),
/// and dual `systemd` / `OpenRC` service management.
pub struct LinuxAdapter {
    init_system: InitSystem,
    cpu_sample: Mutex<Option<CpuStatSample>>,
}

impl LinuxAdapter {
    /// Creates a live Linux adapter, passively detecting `systemd` vs `OpenRC`.
    pub fn new() -> Self {
        Self::with_init_system(InitSystem::detect())
    }

    /// Creates a Linux adapter pinned to an explicit `InitSystem` (useful in tests or custom environments).
    pub fn with_init_system(init_system: InitSystem) -> Self {
        Self {
            init_system,
            cpu_sample: Mutex::new(None),
        }
    }

    /// Returns the detected init system flavor.
    pub fn init_system(&self) -> InitSystem {
        self.init_system
    }
}

impl Default for LinuxAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformAdapter for LinuxAdapter {
    fn info(&self) -> AdapterInfo {
        identity::read_adapter_info(self.init_system)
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
        services::read_services(self.init_system, point_key, elevated)
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::read_service_dependencies(self.init_system, elevated)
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
        services::execute_service_verb(self.init_system, id, verb, dry_run, elevated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_adapter_implements_platform_adapter_and_cold_info() {
        let adapter = LinuxAdapter::with_init_system(InitSystem::Systemd);
        let dyn_ref: &dyn PlatformAdapter = &adapter;
        let info = dyn_ref.info();
        assert_eq!(info.adapter_id, "linux/procfs+sysfs+systemd");
        assert_eq!(info.os_family, "linux");
        assert!(info.capabilities.iter().any(|c| c == "procfs"));
        assert!(info.capabilities.iter().any(|c| c == "systemd"));
    }
}
