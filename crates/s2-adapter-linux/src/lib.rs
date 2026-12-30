#![forbid(unsafe_code)]

pub mod appearance;
pub mod audio;
pub mod battery;
pub mod capabilities;
mod capture;
pub mod clipboard;
pub mod clock;
mod command;
pub mod console;
pub mod desktop;
pub mod devices;
mod dispatch;
pub mod display;
pub mod events;
mod heat;
pub mod host;
pub mod hostname;
pub mod identity;
pub mod media;
pub mod memory;
mod meta;
pub mod packages;
pub mod power;
pub mod probe;
pub mod processes;
mod runtime;
#[cfg(any(target_os = "linux", test))]
mod seat;
pub mod services;
pub mod session;
pub mod setup;
pub mod sockets;
pub mod storage;
pub mod substrate;
mod suggestions;
mod sysfs;
pub mod thermal;

pub use identity::InitSystem;

use crate::appearance::TtyAppearanceState;
use crate::probe::{CachedProbe, LinuxNamespaceProbe};
use desktop::DisplayEncoderProbe;
use host::CpuStatSample;
use media::LinuxMediaProbe;
use s2_engine::{
    AudioCaptureInfo, AudioEncoderSession, ComputeAdapter, DesktopAdapter, DeviceAdapter,
    EncodedDisplayImage, HostAdapter, HostFacts, MediaFileOpenOptions, MediaFileProbe,
    MediaFileReaderSession, MetaAdapter, NetworkAdapter, PackagesAdapter, PowerActionScheduler,
    PowerAdapter, RawAudioChunk, RawDisplayImage, RuntimeAdapter, S2Error, StorageAdapter,
    UpdateJobManager, VideoEncodeOptions, VideoEncoderSession,
};
use s2_spec::{
    AdapterInfo, AudioDeviceRecord, AudioDirection, ClipboardMimeEntry, ConsoleScreen,
    ConsoleVtRecord, DeviceExport, DeviceRecord, DisplayCaptureOptions, DisplayMonitorRecord,
    MemoryPool, MetricSample, NamespaceDescriptor, NamespacePath, NamespaceReadReport,
    NamespaceReceipt, PackageManagerInfo, PackageRecord, PowerStatus, ProcessRecord,
    ServiceDependency, ServiceRecord, ServiceVerb, SessionOverview, SetupReport, SocketBinding,
    StorageVolume, SystemEventRecord, SystemUpdateStatus, UpdateScope,
};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

// Package installs invalidate the next probe without disrupting an active encoder.
#[derive(Default)]
struct HelperProbes {
    display: OnceLock<DisplayEncoderProbe>,
    media: OnceLock<LinuxMediaProbe>,
}

/// Native `#![forbid(unsafe_code)]` Linux adapter backed by `/proc`, `/sys` (PCI/USB/DRM/net/block),
/// and `systemd` / `OpenRC` / `runit` service management.
pub struct LinuxAdapter {
    init_system: InitSystem,
    one_shot: bool,
    cpu_sample: Mutex<Option<CpuStatSample>>,
    ns_cache: Mutex<Option<CachedProbe>>,
    tty_appearance: Mutex<TtyAppearanceState>,
    helpers: Mutex<Arc<HelperProbes>>,
    power_scheduler: Arc<PowerActionScheduler>,
    update_jobs: UpdateJobManager,
}

impl LinuxAdapter {
    fn helpers(&self) -> Arc<HelperProbes> {
        let mut helpers = self
            .helpers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if helpers.media.get().is_some_and(|probe| {
            probe.has_ffmpeg != s2_media::ffmpeg::process::executable("ffmpeg").is_some()
        }) {
            *helpers = Arc::default();
        }
        Arc::clone(&helpers)
    }

    /// Creates a live Linux adapter, passively detecting `systemd`, `OpenRC`, or `runit`.
    pub fn new() -> Self {
        Self::with_init_system(InitSystem::detect())
    }

    /// A one-shot CLI exits after the receipt, so it must wait for suspend.
    /// Long-lived services keep the cancellable scheduler.
    pub fn with_foreground_actions(mut self) -> Self {
        self.one_shot = true;
        self.update_jobs = UpdateJobManager::foreground();
        self.power_scheduler = Arc::new(PowerActionScheduler::foreground());
        self
    }

    /// Creates a Linux adapter pinned to an explicit `InitSystem` (useful in tests or custom environments).
    pub fn with_init_system(init_system: InitSystem) -> Self {
        Self {
            init_system,
            one_shot: false,
            cpu_sample: Mutex::new(None),
            ns_cache: Mutex::new(None),
            tty_appearance: Mutex::new(TtyAppearanceState::default()),
            helpers: Mutex::default(),
            power_scheduler: Arc::new(PowerActionScheduler::new()),
            update_jobs: UpdateJobManager::new(),
        }
    }

    /// Creates a Linux adapter pinned to both an explicit `InitSystem` and a deterministic
    /// [`LinuxNamespaceProbe`] (useful in unit tests and synthetic environments).
    pub fn with_namespace_probe(init_system: InitSystem, probe: LinuxNamespaceProbe) -> Self {
        Self {
            init_system,
            one_shot: false,
            cpu_sample: Mutex::new(None),
            ns_cache: Mutex::new(Some(CachedProbe {
                probe,
                pinned: true,
                captured_at: Instant::now(),
            })),
            tty_appearance: Mutex::new(TtyAppearanceState::default()),
            helpers: Mutex::default(),
            power_scheduler: Arc::new(PowerActionScheduler::new()),
            update_jobs: UpdateJobManager::new(),
        }
    }

    /// Returns the detected init system flavor.
    pub fn init_system(&self) -> InitSystem {
        self.init_system
    }

    fn host_label(&self) -> String {
        self.host_facts()
            .map(|f| f.hostname)
            .unwrap_or_else(|_| self.info().adapter_id)
    }
}

impl Default for LinuxAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl HostAdapter for LinuxAdapter {
    fn host_name(&self) -> Result<s2_spec::NamespaceReadReport, S2Error> {
        Ok(hostname::get_system_name(self.init_system))
    }
    fn rename_host(
        &self,
        name: &s2_engine::intent::HostName,
        dry: bool,
    ) -> Result<s2_spec::NamespaceReceipt, S2Error> {
        hostname::set_system_name(self.init_system, &self.host_label(), name, dry)
    }

    fn info(&self) -> AdapterInfo {
        identity::read_adapter_info(self.init_system)
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        host::read_host_facts(&self.cpu_sample)
    }

    fn setup_check(&self) -> Result<SetupReport, S2Error> {
        let info = self.info();
        let facts = self.host_facts()?;
        Ok(setup::collect_linux_setup(
            &info,
            &facts,
            self.init_system.as_str(),
        ))
    }
}

impl ComputeAdapter for LinuxAdapter {
    fn gpu_acceleration(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        self.diagnostics_for("acceleration")
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        memory::read_memory_pools()
    }
}

impl StorageAdapter for LinuxAdapter {
    fn drive_health(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        self.diagnostics_for("storage")
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        storage::read_storage_volumes()
    }
}

impl DeviceAdapter for LinuxAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        devices::read_devices()
    }
}

impl NetworkAdapter for LinuxAdapter {
    fn wol_nics(&self) -> Result<Vec<s2_spec::WolNicInfo>, S2Error> {
        Ok(self.power_status()?.wol_nics)
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        sockets::read_sockets()
    }
}

#[cfg(test)]
#[path = "../../test_support.rs"]
mod test_support;

#[cfg(test)]
mod tests {
    use std::fs;

    pub(crate) fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let dir = crate::test_support::unique_path(label);
        fs::create_dir(&dir).expect("create temp test dir");
        dir
    }

    use super::*;

    #[test]
    fn linux_adapter_implements_platform_adapter_and_cold_info() {
        let adapter = LinuxAdapter::with_init_system(InitSystem::Systemd);
        let dyn_ref: &dyn s2_engine::SystemAdapter = &adapter;
        let info = dyn_ref.info();
        assert_eq!(info.adapter_id, "linux/procfs+sysfs+systemd");
        assert_eq!(info.os_family, "linux");
        assert!(info.capabilities.iter().any(|c| c == "procfs"));
        assert!(info.capabilities.iter().any(|c| c == "systemd"));
    }

    #[test]
    fn linux_adapter_wires_system_event_subscription_and_wait() {
        let adapter = LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        );
        let dyn_ref: &dyn s2_engine::SystemAdapter = &adapter;
        assert!(dyn_ref.subscribe_system_events().is_some());
        assert!(!dyn_ref.wait_namespace_event("system.audio.inventory", Duration::from_millis(5)));
    }

    #[test]
    fn linux_adapter_wires_media_codecs_with_rust_baselines() {
        let adapter = LinuxAdapter::with_init_system(InitSystem::Systemd);
        let dyn_ref: &dyn s2_engine::SystemAdapter = &adapter;
        let codecs = dyn_ref.media_codecs();
        assert!(codecs.iter().any(|c| c == "rust/png-decode"));
        assert!(codecs.iter().any(|c| c == "rust/fmp4-muxer"));
        assert!(codecs.iter().any(|c| c == "rust/wav"));
    }

    #[test]
    fn linux_adapter_wires_operator_capabilities_and_dry_run_actions() {
        let headless = LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        );
        let dyn_ref: &dyn s2_engine::SystemAdapter = &headless;
        let caps = dyn_ref.namespace_capabilities();
        assert!(caps.iter().any(|d| d.namespace == "system.power"));
        assert!(caps.iter().any(|d| d.namespace == "system.power.reboot"));
        assert!(
            caps.iter()
                .any(|d| d.namespace == "system.power.wake_on_lan.inventory")
        );
        assert!(caps.iter().any(|d| d.namespace == "system.session"));
        assert!(caps.iter().any(|d| d.namespace == "system.session.uptime"));
        assert!(!caps.iter().any(|d| d.namespace == "system.session.lock"));
        assert!(caps.iter().any(|d| d.namespace == "system.substrate"));
        assert!(
            caps.iter()
                .any(|d| d.namespace == "system.substrate.uptime")
        );
        assert!(
            caps.iter()
                .any(|d| d.namespace == "system.package.inventory")
        );
        assert!(caps.iter().any(|d| d.namespace == "system.package.updates"));
        assert!(
            caps.iter()
                .any(|d| d.namespace == "system.package.manager.inventory")
        );
        assert!(caps.iter().any(|d| d.namespace == "system.update"));
        assert!(caps.iter().any(|d| d.namespace == "system.update.check"));

        let check_dry = dyn_ref.system_update_check(true).unwrap();
        assert!(check_dry.dry_run);
        assert_eq!(check_dry.outcome, "planned_dry_run");
        let _status = dyn_ref.system_update_status().unwrap();
        let _managers = dyn_ref.package_managers().unwrap();

        let dry = dyn_ref.power_action("reboot", 5, true).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.outcome, "planned_dry_run");
        assert_eq!(dry.native_action.as_deref(), Some("systemctl reboot"));

        // Graphical systemd probe advertises system.session.lock
        let desktop_probe = LinuxNamespaceProbe::from_signals(&crate::probe::ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            has_timedatectl: true,
            ..crate::probe::ProbeSignals::default()
        });
        let desktop = LinuxAdapter::with_namespace_probe(InitSystem::Systemd, desktop_probe);
        assert!(
            desktop
                .namespace_capabilities()
                .iter()
                .any(|d| d.namespace == "system.session.lock")
        );
    }
}
