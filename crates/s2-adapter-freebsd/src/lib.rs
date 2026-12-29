#![forbid(unsafe_code)]

pub mod appearance;
pub mod audio;
pub mod battery;
pub mod capabilities;
mod capture;
mod clipboard;
pub mod clock;
mod cmd;
pub mod console;
pub mod desktop;
pub mod devices;
mod diagnostics;
mod display;
pub mod host;
pub mod hostname;
pub mod identity;
pub mod memory;
mod meta;
pub mod packages;
pub mod power;
pub mod probe;
pub mod processes;
mod runtime;
pub mod services;
pub mod session;
pub mod setup;
pub mod sockets;
pub mod storage;
pub mod substrate;
mod suggestions;
pub mod thermal;

use crate::console::TtyAppearanceState;
use crate::probe::{CachedProbe, FreeBsdNamespaceProbe};
use host::CpuTimeSample;
use s2_engine::{
    ComputeAdapter, DesktopAdapter, DeviceAdapter, HostAdapter, HostFacts, MetaAdapter,
    NetworkAdapter, PackagesAdapter, PowerActionScheduler, PowerAdapter, RuntimeAdapter, S2Error,
    StorageAdapter, UpdateJobManager,
};
use s2_spec::{
    AdapterInfo, AudioDeviceRecord, DeviceExport, DeviceRecord, MemoryPool, MetricSample,
    NamespaceDescriptor, NamespacePath, NamespaceReadReport, NamespaceReceipt, PackageManagerInfo,
    PackageRecord, PowerStatus, ProcessRecord, ServiceDependency, ServiceRecord, ServiceVerb,
    SessionOverview, SetupReport, SocketBinding, StorageVolume, SystemUpdateStatus, UpdateScope,
    packages_namespace_descriptors, power_namespace_descriptors, session_namespace_descriptors,
    substrate_namespace_descriptors, update_namespace_descriptors,
};
use std::sync::Mutex;
use std::time::Instant;

/// Native `#![forbid(unsafe_code)]` FreeBSD adapter backed by `sysctl`, ZFS ARC & pool dedup,
/// `geom`, `pciconf`, `ifconfig`, `rc.d`, `ps`, `sockstat`, and OSS `/dev/sndstat` + `mixer`.
pub struct FreeBsdAdapter {
    media: Mutex<std::sync::Arc<std::sync::OnceLock<s2_media::ffmpeg::MediaProbe>>>,
    cpu_sample: Mutex<Option<CpuTimeSample>>,
    ns_cache: Mutex<Option<CachedProbe>>,
    tty_appearance: Mutex<TtyAppearanceState>,
    power_scheduler: PowerActionScheduler,
    update_jobs: UpdateJobManager,
}

impl FreeBsdAdapter {
    pub fn with_foreground_actions(mut self) -> Self {
        self.power_scheduler = PowerActionScheduler::foreground();
        self.update_jobs = UpdateJobManager::foreground();
        self
    }

    /// Creates a live FreeBSD adapter with passive, on-demand capability probing.
    pub fn new() -> Self {
        Self {
            media: Default::default(),
            cpu_sample: Mutex::new(None),
            ns_cache: Mutex::new(None),
            tty_appearance: Mutex::new(TtyAppearanceState::default()),
            power_scheduler: PowerActionScheduler::new(),
            update_jobs: UpdateJobManager::new(),
        }
    }

    /// Creates a FreeBSD adapter pinned to an explicit [`FreeBsdNamespaceProbe`]
    /// (useful in cross-platform unit tests and deterministic fixtures).
    pub fn with_namespace_probe(probe: FreeBsdNamespaceProbe) -> Self {
        Self {
            media: Default::default(),
            cpu_sample: Mutex::new(None),
            ns_cache: Mutex::new(Some(CachedProbe {
                probe,
                pinned: true,
                captured_at: Instant::now(),
            })),
            tty_appearance: Mutex::new(TtyAppearanceState::default()),
            power_scheduler: PowerActionScheduler::new(),
            update_jobs: UpdateJobManager::new(),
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

impl HostAdapter for FreeBsdAdapter {
    fn host_name(&self) -> Result<s2_spec::NamespaceReadReport, S2Error> {
        hostname::get_system_name()
    }
    fn rename_host(
        &self,
        name: &s2_engine::intent::HostName,
        dry: bool,
    ) -> Result<s2_spec::NamespaceReceipt, S2Error> {
        hostname::set_system_name(&self.host_label(), name, dry)
    }

    fn info(&self) -> AdapterInfo {
        identity::read_adapter_info()
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        host::read_host_facts(&self.cpu_sample)
    }

    fn setup_check(&self) -> Result<SetupReport, S2Error> {
        let info = self.info();
        let facts = self.host_facts()?;
        Ok(setup::collect_freebsd_setup(&info, &facts))
    }
}

impl ComputeAdapter for FreeBsdAdapter {
    fn gpu_acceleration(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        self.diagnostics_for("acceleration")
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        memory::read_memory_pools()
    }
}

impl StorageAdapter for FreeBsdAdapter {
    fn drive_health(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        self.diagnostics_for("storage")
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        storage::read_storage_volumes()
    }
}

impl DeviceAdapter for FreeBsdAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        devices::read_devices()
    }
}

impl NetworkAdapter for FreeBsdAdapter {
    fn wol_nics(&self) -> Result<Vec<s2_spec::WolNicInfo>, S2Error> {
        Ok(self.power_status()?.wol_nics)
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        sockets::read_sockets()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freebsd_adapter_implements_platform_adapter_and_cold_info() {
        let adapter = FreeBsdAdapter::with_namespace_probe(FreeBsdNamespaceProbe::with_oss_audio());
        let dyn_ref: &dyn s2_engine::SystemAdapter = &adapter;
        let info = dyn_ref.info();
        assert_eq!(info.adapter_id, "freebsd/sysctl+zfs+rcd");
        assert_eq!(info.os_family, "freebsd");
        assert!(info.capabilities.iter().any(|c| c == "sysctl"));
        assert!(info.capabilities.iter().any(|c| c == "zfs_arc"));
        assert!(info.capabilities.iter().any(|c| c == "zfs_pool_dedup"));
        assert!(info.capabilities.iter().any(|c| c == "oss_mixer"));

        let caps = dyn_ref.namespace_capabilities();
        assert!(
            caps.iter()
                .any(|c| c.namespace == "system.audio.playback.volume")
        );
        assert!(caps.iter().any(|c| c.namespace == "system.clock"));
        assert!(caps.iter().any(|c| c.namespace == "system.events"));
        assert!(caps.iter().any(|c| c.namespace == "system.power"));
        assert!(caps.iter().any(|c| c.namespace == "system.power.reboot"));
        assert!(caps.iter().any(|c| c.namespace == "system.session"));
        assert!(caps.iter().any(|c| c.namespace == "system.session.uptime"));
        assert!(!caps.iter().any(|c| c.namespace == "system.session.lock"));
        assert!(caps.iter().any(|c| c.namespace == "system.substrate"));
        assert!(
            caps.iter()
                .any(|c| c.namespace == "system.substrate.uptime")
        );

        let dry_reboot = dyn_ref.power_action("reboot", 5, true).unwrap();
        assert_eq!(dry_reboot.outcome, "planned_dry_run");
        assert_eq!(dry_reboot.native_action.as_deref(), Some("shutdown -r now"));
        assert!(matches!(
            dyn_ref.session_lock(true),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
    }

    #[test]
    fn freebsd_adapter_headless_probe_omits_audio_honestly() {
        let adapter =
            FreeBsdAdapter::with_namespace_probe(FreeBsdNamespaceProbe::headless_no_audio());
        let dyn_ref: &dyn s2_engine::SystemAdapter = &adapter;
        let caps = dyn_ref.namespace_capabilities();
        assert!(!caps.iter().any(|c| c.namespace.starts_with("system.audio")));
        assert!(caps.iter().any(|c| c.namespace == "system.clock.utc"));
    }
}
