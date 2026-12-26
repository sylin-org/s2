#![forbid(unsafe_code)]

pub mod console;
pub mod desktop;
pub mod devices;
pub mod events;
pub mod host;
pub mod identity;
pub mod media;
pub mod memory;
pub mod metrics;
pub mod namespaces;
pub mod operator;
pub mod packages;
pub mod processes;
pub mod services;
pub mod setup;
mod telemetry;
mod heat;
pub mod sockets;
pub mod storage;
mod suggestions;

pub use identity::InitSystem;

use desktop::DisplayEncoderProbe;
use host::CpuStatSample;
use media::LinuxMediaProbe;
use namespaces::{CachedProbe, LinuxNamespaceProbe, TtyAppearanceState};
use s2_engine::{
    AudioCaptureInfo, AudioEncoderSession, EncodedDisplayImage, HostFacts, MediaFileOpenOptions,
    MediaFileProbe, MediaFileReaderSession, PlatformAdapter, PowerActionScheduler, RawAudioChunk,
    RawDisplayImage, S2Error, UpdateJobManager, VideoEncodeOptions, VideoEncoderSession,
};
use s2_spec::{
    AdapterInfo, AudioDeviceRecord, AudioDirection, ClipboardMimeEntry, ConsoleScreen,
    ConsoleVtRecord, DeviceExport, DeviceRecord, DisplayCaptureOptions, DisplayMonitorRecord,
    MemoryPool, MetricSample, MutationReceipt, NamespaceDescriptor, NamespacePath,
    NamespaceReadReport, NamespaceReceipt, PackageManagerInfo, PackageRecord, PowerStatus,
    ProcessRecord, ServiceDependency, ServiceRecord, ServiceVerb, SessionOverview, SetupReport,
    SocketBinding, StorageVolume, SystemEventRecord, SystemUpdateStatus, UpdateScope,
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
    cpu_sample: Mutex<Option<CpuStatSample>>,
    ns_cache: Mutex<Option<CachedProbe>>,
    tty_appearance: Mutex<TtyAppearanceState>,
    helpers: Mutex<Arc<HelperProbes>>,
    power_scheduler: Arc<PowerActionScheduler>,
    update_jobs: UpdateJobManager,
}

impl LinuxAdapter {
    fn helpers(&self) -> Arc<HelperProbes> {
        Arc::clone(&self.helpers.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// Creates a live Linux adapter, passively detecting `systemd`, `OpenRC`, or `runit`.
    pub fn new() -> Self {
        Self::with_init_system(InitSystem::detect())
    }

    /// Creates a Linux adapter pinned to an explicit `InitSystem` (useful in tests or custom environments).
    pub fn with_init_system(init_system: InitSystem) -> Self {
        Self {
            init_system,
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

    fn wait_namespace_event(&self, namespace: &str, timeout: Duration) -> bool {
        if !events::is_audio_namespace(namespace) {
            std::thread::sleep(timeout);
            return false;
        }
        events::LinuxEventHub::global().wait_namespace_event(namespace, timeout)
    }

    fn subscribe_system_events(&self) -> Option<broadcast::Receiver<SystemEventRecord>> {
        Some(events::LinuxEventHub::global().subscribe())
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        namespaces::namespace_capabilities(&self.ns_cache, self.init_system)
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        let host = self.host_label();
        namespaces::namespace_get(
            &self.ns_cache,
            &self.tty_appearance,
            self.init_system,
            &host,
            path,
            mime_hint,
        )
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        let host = self.host_label();
        namespaces::namespace_audio_devices(&self.ns_cache, &host)
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        let host = self.host_label();
        namespaces::namespace_clipboard_mimes(&self.ns_cache, &host)
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let host = self.host_label();
        namespaces::namespace_set(
            &self.ns_cache,
            &self.tty_appearance,
            self.init_system,
            &host,
            path,
            args,
            blob,
            dry_run,
        )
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

    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        let host = self.host_label();
        namespaces::start_audio_capture(&self.ns_cache, &host, device_key, direction, tx, stop)
    }

    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        desktop::namespace_display_monitors(&self.ns_cache)
    }

    fn namespace_console_vts(&self) -> Result<Vec<ConsoleVtRecord>, S2Error> {
        let host = self.host_label();
        console::list_console_vts_from(Path::new("/dev"), Path::new("/sys"))
            .map_err(|e| console::attach_host(e, &host))
    }

    fn namespace_console_screen(&self, vt_key: Option<&str>) -> Result<ConsoleScreen, S2Error> {
        let host = self.host_label();
        console::read_console_screen_from(Path::new("/dev"), Path::new("/sys"), vt_key)
            .map_err(|e| console::attach_host(e, &host))
    }

    fn thermal_readings(&self) -> Vec<s2_spec::ThermalReading> {
        heat::thermal()
    }

    fn last_battery_presence(&self) -> Option<s2_spec::HistoricalSignal> {
        telemetry::last_battery_presence()
    }

    fn power_snapshot(&self) -> Result<(s2_spec::PowerTelemetry, Option<Vec<s2_spec::BatteryReading>>), S2Error> {
        Ok(telemetry::snapshot())
    }

    fn batteries(&self) -> Option<Vec<s2_spec::BatteryReading>> {
        telemetry::batteries()
    }

    fn power_telemetry(&self) -> Result<Vec<s2_spec::PowerTelemetry>, S2Error> {
        Ok(vec![telemetry::power()])
    }

    fn diagnostics(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Ok(telemetry::diagnostics())
    }

    fn power_inhibitors(&self) -> Result<Vec<s2_spec::PowerInhibitor>, S2Error> {
        telemetry::power_inhibitors().ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: "system.power.inhibitors".into(), host: self.info().adapter_id,
            reason: "The OS source is unavailable, access is restricted, or its output was not recognized".into(),
            siblings: vec!["system.power.telemetry".into()],
        })
    }

    fn power_history(&self) -> Result<Vec<s2_spec::PowerEvent>, S2Error> {
        telemetry::power_history().ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: "system.power.history".into(), host: self.info().adapter_id,
            reason: "The OS source is unavailable, access is restricted, or its output was not recognized".into(),
            siblings: vec!["system.power.telemetry".into()],
        })
    }

    fn power_status(&self) -> Result<PowerStatus, S2Error> {
        Ok(operator::read_power_status(&self.power_scheduler))
    }

    fn power_action(
        &self,
        action: &str,
        delay_secs: u64,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        operator::execute_power_action(
            self.init_system,
            elevated,
            &self.power_scheduler,
            action,
            delay_secs,
            dry_run,
        )
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(operator::read_session_overview(self.init_system))
    }

    fn session_lock(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        operator::execute_session_lock(self.init_system, dry_run)
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        operator::detect_substrate_supervisor(self.init_system)
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        operator::execute_substrate_restart(self.init_system, elevated, dry_run)
    }

    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(packages::detect_package_managers())
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        Ok(suggestions::collect())
    }

    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        packages::list_installed_packages()
    }

    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        packages::list_package_updates()
    }

    fn package_action(
        &self,
        action: &str,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        let host = self.host_label();
        let result = packages::execute_package_action(&host, elevated, action, args, dry_run);
        if !dry_run && matches!(action, "install" | "remove" | "upgrade") {
            // A failed transaction may also have installed some packages.
            *self.helpers.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::default();
            let mut cache = self.ns_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if cache.as_ref().is_some_and(|entry| !entry.pinned) {
                *cache = None;
            }
        }
        result
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(packages::read_system_update_status(
            self.init_system,
            &self.update_jobs,
        ))
    }

    fn system_update_check(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        packages::execute_system_update_check(dry_run)
    }

    fn system_update_run(
        &self,
        scope: UpdateScope,
        auto_reboot: bool,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        let host = self.host_label();
        packages::execute_system_update_run(
            self.init_system,
            &host,
            elevated,
            &self.update_jobs,
            &self.power_scheduler,
            scope,
            auto_reboot,
            dry_run,
        )
    }

    #[cfg(target_os = "linux")]
    fn open_display_session(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Option<Result<Box<dyn s2_engine::display::DisplayCaptureSession>, S2Error>> {
        desktop::wlroots_seat::open(monitor_key, opts)
    }

    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        let host = self.host_label();
        desktop::capture_display_screenshot(&self.ns_cache, &host, monitor_key, opts)
    }

    fn display_encoders(&self) -> Vec<String> {
        desktop::display_encoders(&self.helpers().display)
    }

    fn encode_display_image(
        &self,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
        prefer_jpeg: bool,
    ) -> Option<EncodedDisplayImage> {
        desktop::encode_display_image(&self.helpers().display, img, opts, prefer_jpeg)
    }

    fn media_codecs(&self) -> Vec<String> {
        media::media_codecs(&self.helpers().media)
    }

    fn decode_image_file(&self, path: &str) -> Result<RawDisplayImage, S2Error> {
        let host = self.host_label();
        media::decode_image_file(&self.helpers().media, &host, path)
    }

    fn open_h264_encoder(
        &self,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_h264_encoder(&self.helpers().media, &host, width, height, fps)
    }

    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_h264_encoder_with_options(&self.helpers().media, &host, opts)
    }

    fn probe_media_file(&self, path: &str) -> Result<MediaFileProbe, S2Error> {
        let host = self.host_label();
        media::probe_media_file(&self.helpers().media, &host, path)
    }

    fn open_media_file(
        &self,
        opts: MediaFileOpenOptions,
    ) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
        let host = self.host_label();
        media::open_media_file(&self.helpers().media, &host, opts)
    }

    fn open_aac_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_aac_encoder(&self.helpers().media, &host, sample_rate, channels)
    }

    fn open_mp3_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_mp3_encoder(&self.helpers().media, &host, sample_rate, channels)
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

    #[test]
    fn linux_adapter_wires_system_event_subscription_and_wait() {
        let adapter = LinuxAdapter::with_namespace_probe(
            InitSystem::Systemd,
            LinuxNamespaceProbe::headless_stone(),
        );
        let dyn_ref: &dyn PlatformAdapter = &adapter;
        assert!(dyn_ref.subscribe_system_events().is_some());
        assert!(!dyn_ref.wait_namespace_event("system.audio.devices", Duration::from_millis(5)));
    }

    #[test]
    fn linux_adapter_wires_media_codecs_with_rust_baselines() {
        let adapter = LinuxAdapter::with_init_system(InitSystem::Systemd);
        let dyn_ref: &dyn PlatformAdapter = &adapter;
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
        let dyn_ref: &dyn PlatformAdapter = &headless;
        let caps = dyn_ref.namespace_capabilities();
        assert!(caps.iter().any(|d| d.namespace == "system.power"));
        assert!(caps.iter().any(|d| d.namespace == "system.power.reboot"));
        assert!(caps.iter().any(|d| d.namespace == "system.power.wol"));
        assert!(caps.iter().any(|d| d.namespace == "system.session"));
        assert!(caps.iter().any(|d| d.namespace == "system.session.uptime"));
        assert!(!caps.iter().any(|d| d.namespace == "system.session.lock"));
        assert!(caps.iter().any(|d| d.namespace == "system.substrate"));
        assert!(caps.iter().any(|d| d.namespace == "system.substrate.uptime"));
        assert!(caps.iter().any(|d| d.namespace == "system.packages"));
        assert!(caps.iter().any(|d| d.namespace == "system.packages.updates"));
        assert!(caps.iter().any(|d| d.namespace == "system.packages.managers"));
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
        let desktop_probe = LinuxNamespaceProbe::from_signals(&namespaces::ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            has_timedatectl: true,
            ..namespaces::ProbeSignals::default()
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
