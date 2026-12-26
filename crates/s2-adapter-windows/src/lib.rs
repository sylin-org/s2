//! Native Windows OS adapter for S².
//!
//! Uses direct Win32, DXGI 1.4, SetupAPI/CfgMgr32, IP Helper, Toolhelp32, and Service Control
//! Manager APIs via the `windows` crate — zero PowerShell/WMIC/cmd subprocess spawning.

#[cfg(windows)]
mod battery_ffi;
#[cfg(windows)]
mod devices;
#[cfg(windows)]
mod display;
#[cfg(windows)]
mod events;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod identity;
#[cfg(windows)]
pub mod koi_pipe;
#[cfg(windows)]
pub mod local_relay;
#[cfg(windows)]
mod media;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod metrics;
#[cfg(windows)]
mod namespaces;
#[cfg(windows)]
mod operator;
#[cfg(windows)]
mod packages;
#[cfg(windows)]
mod processes;
#[cfg(windows)]
mod services;
#[forbid(unsafe_code)]
pub mod setup;
#[cfg(windows)]
mod telemetry;
#[cfg(windows)]
mod sockets;
#[cfg(windows)]
mod storage;
#[cfg(windows)]
mod suggestions;
#[cfg(windows)]
mod win32_util;

use s2_engine::{HostFacts, PlatformAdapter, S2Error};
#[cfg(windows)]
use s2_engine::{
    AudioCaptureInfo, AudioEncoderSession, DisplayCaptureSession, EncodedDisplayImage,
    HardwareAccel, MediaFileOpenOptions, MediaFileProbe, MediaFileReaderSession,
    PowerActionScheduler, RawAudioChunk, RawDisplayImage, UpdateJobManager, VideoEncodeOptions,
    VideoEncoderSession,
};
use s2_spec::{
    AdapterInfo, DeviceExport, DeviceRecord, MemoryPool, MetricSample, MutationReceipt,
    ProcessRecord, ServiceDependency, ServiceRecord, ServiceVerb, SocketBinding, StorageVolume,
};
#[cfg(windows)]
use s2_spec::{
    AudioDeviceRecord, AudioDirection, ClipboardMimeEntry, DisplayCaptureOptions,
    DisplayMonitorRecord, NamespaceDescriptor, NamespacePath, NamespaceReadReport,
    NamespaceReceipt, PackageManagerInfo, PackageRecord, PowerStatus, SessionOverview, SetupReport,
    SystemEventRecord, SystemUpdateStatus, UpdateScope,
};
#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
#[cfg(windows)]
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::Duration;
#[cfg(windows)]
use tokio::sync::broadcast;

/// Native Windows implementation of [`PlatformAdapter`].
#[derive(Default)]
pub struct WindowsAdapter {
    #[cfg(windows)]
    cpu_sampler: host::CpuSampler,
    #[cfg(windows)]
    power_scheduler: PowerActionScheduler,
    #[cfg(windows)]
    update_jobs: UpdateJobManager,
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

    fn wait_namespace_event(&self, namespace: &str, timeout: Duration) -> bool {
        events::wait_namespace_event(namespace, timeout)
    }

    fn subscribe_system_events(&self) -> Option<broadcast::Receiver<SystemEventRecord>> {
        Some(events::subscribe_system_events())
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        namespaces::namespace_capabilities()
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        namespaces::namespace_get(path, mime_hint)
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        namespaces::namespace_audio_devices()
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        namespaces::namespace_clipboard_mimes()
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        namespaces::namespace_set(path, args, blob, dry_run)
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        namespaces::namespace_run(path, args, dry_run)
    }

    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        namespaces::start_audio_capture(device_key, direction, tx, stop)
    }

    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        display::collect_display_monitors()
    }

    fn thermal_readings(&self) -> Vec<s2_spec::ThermalReading> {
        telemetry::thermal()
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
        let elevated = identity::is_process_token_elevated();
        operator::execute_power_action(elevated, &self.power_scheduler, action, delay_secs, dry_run)
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(operator::read_session_overview())
    }

    fn session_lock(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        operator::execute_session_lock(dry_run)
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        operator::detect_substrate_supervisor()
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        operator::execute_substrate_restart(elevated, dry_run)
    }

    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(packages::detect_package_managers())
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        let mut rows = suggestions::hardware();
        if media::is_ffmpeg_available()
            || !self.namespace_audio_devices().is_ok_and(|devices| !devices.is_empty())
        {
            return Ok(rows);
        }
        rows.push(s2_spec::PackageSuggestion {
            id: "media-codecs".into(),
            name: "Gyan.FFmpeg".into(),
            manager: "winget".into(),
            category: "media".into(),
            capability: "system.audio.devices".into(),
            benefit: "extend".into(),
            helper: "ffmpeg".into(),
            reason: "An audio device is present. FFmpeg adds optional MP3 encoding alongside native codecs.".into(),
            installable: packages::find_winget_exe().is_some(),
        });
        Ok(rows)
    }

    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Ok(packages::list_installed_packages())
    }

    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Ok(packages::list_package_updates())
    }

    fn package_action(
        &self,
        action: &str,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        packages::execute_package_action(elevated, action, args, dry_run)
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(packages::read_system_update_status(
            &self.power_scheduler,
            &self.update_jobs,
        ))
    }

    fn system_update_check(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        packages::execute_system_update_check(elevated, dry_run)
    }

    fn system_update_run(
        &self,
        scope: UpdateScope,
        auto_reboot: bool,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        packages::execute_system_update_run(elevated, &self.update_jobs, scope, auto_reboot, dry_run)
    }

    fn open_display_session(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Option<Result<Box<dyn DisplayCaptureSession>, S2Error>> {
        Some(display::open_display_session(monitor_key, opts))
    }

    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        display::capture_display_screenshot(monitor_key, opts)
    }

    fn display_encoders(&self) -> Vec<String> {
        vec![
            "windows/wic-png".into(),
            "windows/wic-jpeg".into(),
            "rust/deflate-png".into(),
            "rust/raw-png".into(),
        ]
    }

    fn encode_display_image(
        &self,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
        prefer_jpeg: bool,
    ) -> Option<EncodedDisplayImage> {
        display::encode_with_wic(img, opts, prefer_jpeg)
    }

    fn media_codecs(&self) -> Vec<String> {
        let mut codecs: Vec<String> = media::probe_windows_hw_h264_mfts()
            .iter()
            .map(|&name| name.to_owned())
            .collect();
        codecs.extend([
            "windows/mf-h264".into(),
            "windows/mf-aac".into(),
            "windows/mf-source-reader".into(),
            "windows/wic-decode".into(),
            "rust/fmp4-muxer".into(),
            "rust/wav".into(),
        ]);
        if media::is_ffmpeg_available() {
            codecs.push("ffmpeg/mp3".into());
        }
        codecs
    }

    fn decode_image_file(&self, path: &str) -> Result<RawDisplayImage, S2Error> {
        let normalized = s2_engine::pipeline::normalize_file_path(path);
        if normalized.to_ascii_lowercase().ends_with(".ppm") {
            return s2_engine::pipeline::decode_ppm_p6_file(&normalized);
        }
        display::decode_image_file_with_wic(&normalized)
    }

    fn open_h264_encoder(
        &self,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        self.open_h264_encoder_with_options(VideoEncodeOptions {
            width,
            height,
            fps,
            bitrate_kbps: None,
            hw: HardwareAccel::Auto,
        })
    }

    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        media::open_h264_encoder_with_options(opts)
    }

    fn probe_media_file(&self, path: &str) -> Result<MediaFileProbe, S2Error> {
        media::probe_media_file(path)
    }

    fn open_media_file(
        &self,
        opts: MediaFileOpenOptions,
    ) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
        media::open_media_file(opts)
    }

    fn open_aac_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        media::open_aac_encoder(sample_rate, channels)
    }

    fn open_mp3_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        media::open_mp3_encoder(sample_rate, channels)
    }

    fn setup_check(&self) -> Result<SetupReport, S2Error> {
        let info = self.info();
        let facts = self.host_facts()?;
        Ok(setup::collect_windows_setup(&info, &facts))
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
            if pool.available_measured {
                assert_eq!(
                    pool.used_mb + pool.available_mb,
                    pool.total_mb,
                    "expected used_mb + available_mb == total_mb for measured pool {}",
                    pool.id
                );
            } else {
                // Headless / Microsoft Basic Render Driver reports capacity_only:
                // S² must never fabricate free headroom when live usage is unmeasured.
                assert_eq!(pool.measurement_kind, s2_spec::MemoryMeasurementKind::capacity_only);
                assert_eq!(pool.available_mb, 0);
            }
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

    #[test]
    fn live_wave1_namespace_capabilities_and_secret_sensitivity() {
        let adapter = WindowsAdapter::new();
        let caps = adapter.namespace_capabilities();
        assert!(caps.len() >= 18, "expected full Wave-1 capability catalog");

        let audio = caps
            .iter()
            .find(|c| c.namespace == "system.audio.volume")
            .expect("system.audio.volume descriptor");
        assert_eq!(audio.backend, "windows/wasapi");

        let app = caps
            .iter()
            .find(|c| c.namespace == "system.appearance.theme")
            .expect("system.appearance.theme descriptor");
        assert_eq!(app.backend, "windows/dwm+desktop");

        let clk = caps
            .iter()
            .find(|c| c.namespace == "system.clock.utc")
            .expect("system.clock.utc descriptor");
        assert_eq!(clk.backend, "windows/win32-clock+w32tm");

        for clip_ns in [
            "system.clipboard",
            "system.clipboard.mime",
            "system.clipboard.clear",
        ] {
            let desc = caps
                .iter()
                .find(|c| c.namespace == clip_ns)
                .unwrap_or_else(|| panic!("missing descriptor for {clip_ns}"));
            assert_eq!(desc.backend, "windows/win32-clipboard");
            assert_eq!(
                desc.sensitivity,
                s2_spec::NamespaceSensitivity::Secret,
                "{clip_ns} must keep NamespaceSensitivity::Secret"
            );
        }
    }

    #[test]
    fn live_wave1_audio_reads_and_dry_run_plans() {
        let adapter = WindowsAdapter::new();
        let devices = adapter
            .namespace_audio_devices()
            .expect("namespace_audio_devices");
        let subtree = adapter
            .namespace_get(&NamespacePath::parse("system.audio").unwrap(), None)
            .expect("system.audio subtree");
        assert_eq!(subtree.backend, "windows/wasapi");
        if let s2_spec::NamespaceValue::Subtree { ref entries } = subtree.value {
            assert!(entries.contains_key("volume"));
            assert!(entries.contains_key("muted"));
            assert!(entries.contains_key("playback"));
            assert!(entries.contains_key("recording"));
            assert!(entries.contains_key("playback_count"));
            assert!(entries.contains_key("recording_count"));
        } else {
            panic!("expected Subtree for system.audio");
        }

        if let Some(first_pb) = devices
            .iter()
            .find(|d| d.direction == s2_spec::AudioDirection::Playback)
        {
            assert!(!first_pb.id.is_empty());
            assert!(!first_pb.native_id.is_empty());
            assert!((0.0..=1.0).contains(&first_pb.volume));

            // Keyed item read by slug, native_id, and exact name
            let item_path = NamespacePath::parse(&format!(
                "system.audio.devices.playback/{}",
                first_pb.id
            ))
            .unwrap();
            let item = adapter
                .namespace_get(&item_path, None)
                .expect("audio device item read");
            assert!(matches!(item.value, s2_spec::NamespaceValue::Subtree { .. }));

            let vol_path = NamespacePath::parse(&format!(
                "system.audio.devices.playback/{}.volume",
                first_pb.id
            ))
            .unwrap();
            let vol = adapter
                .namespace_get(&vol_path, None)
                .expect("audio device volume read");
            assert!(matches!(vol.value, s2_spec::NamespaceValue::Float { .. }));

            // Dry-run writes must NEVER mutate live state
            let plan_vol = adapter
                .namespace_set(
                    &NamespacePath::parse("audio.volume").unwrap(),
                    &["50%".into()],
                    None,
                    true,
                )
                .expect("dry-run audio.volume");
            assert!(plan_vol.dry_run);
            assert_eq!(plan_vol.outcome, "planned_dry_run");
            assert_eq!(plan_vol.current, Some(serde_json::json!(0.5)));

            let plan_mute = adapter
                .namespace_set(
                    &NamespacePath::parse("audio.muted").unwrap(),
                    &["toggle".into()],
                    None,
                    true,
                )
                .expect("dry-run audio.muted");
            assert!(plan_mute.dry_run);
            assert_eq!(plan_mute.outcome, "planned_dry_run");

            let plan_item_vol = adapter
                .namespace_set(&vol_path, &["0.42".into()], None, true)
                .expect("dry-run device item volume");
            assert!(plan_item_vol.dry_run);
            assert_eq!(plan_item_vol.outcome, "planned_dry_run");

            let plan_def = adapter
                .namespace_set(
                    &NamespacePath::parse("audio.device.playback").unwrap(),
                    std::slice::from_ref(&first_pb.id),
                    None,
                    true,
                )
                .expect("dry-run default playback");
            assert!(plan_def.dry_run);
            assert_eq!(plan_def.outcome, "planned_dry_run");
        }
    }

    #[test]
    fn live_wave1_appearance_reads_and_dry_run_plans() {
        let adapter = WindowsAdapter::new();
        let subtree = adapter
            .namespace_get(&NamespacePath::parse("appearance").unwrap(), None)
            .expect("system.appearance");
        assert_eq!(subtree.backend, "windows/dwm+desktop");
        if let s2_spec::NamespaceValue::Subtree { ref entries } = subtree.value {
            for k in [
                "theme",
                "background_image",
                "background_fit",
                "background_color",
                "foreground_color",
            ] {
                assert!(entries.contains_key(k), "missing appearance key `{k}`");
            }
        } else {
            panic!("expected Subtree for system.appearance");
        }

        let theme = adapter
            .namespace_get(&NamespacePath::parse("appearance.theme").unwrap(), None)
            .expect("appearance.theme");
        assert!(matches!(
            theme.value,
            s2_spec::NamespaceValue::String { ref value } if value == "dark" || value == "light"
        ));

        let bg_color = adapter
            .namespace_get(
                &NamespacePath::parse("appearance.background.color").unwrap(),
                None,
            )
            .expect("background.color");
        assert!(matches!(
            bg_color.value,
            s2_spec::NamespaceValue::Color { ref value } if value.starts_with('#') && value.len() == 7
        ));

        let fg_color = adapter
            .namespace_get(
                &NamespacePath::parse("appearance.foreground.color").unwrap(),
                None,
            )
            .expect("foreground.color");
        assert!(matches!(
            fg_color.value,
            s2_spec::NamespaceValue::Color { ref value } if value.starts_with('#') && value.len() == 7
        ));

        // Dry-run plans (zero live mutation)
        let plan_theme = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.theme").unwrap(),
                &["toggle".into()],
                None,
                true,
            )
            .expect("dry-run theme");
        assert_eq!(plan_theme.outcome, "planned_dry_run");

        let plan_bg = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.background.color").unwrap(),
                &["slate".into()],
                None,
                true,
            )
            .expect("dry-run bg color");
        assert_eq!(plan_bg.outcome, "planned_dry_run");
        assert_eq!(plan_bg.current, Some(serde_json::json!("#708090")));

        let plan_fg = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.foreground.color").unwrap(),
                &["1e1e2e".into()],
                None,
                true,
            )
            .expect("dry-run fg color");
        assert_eq!(plan_fg.outcome, "planned_dry_run");
        assert_eq!(plan_fg.current, Some(serde_json::json!("#1e1e2e")));

        // Dry-run wallpaper against an existing file (Cargo.toml)
        let cargo_toml = env!("CARGO_MANIFEST_DIR").to_owned() + "\\Cargo.toml";
        let plan_wp = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.background.image").unwrap(),
                &[cargo_toml, "contain".into()],
                None,
                true,
            )
            .expect("dry-run wallpaper");
        assert_eq!(plan_wp.outcome, "planned_dry_run");
    }

    #[test]
    fn live_wave1_clock_reads_and_dry_run_plans() {
        let adapter = WindowsAdapter::new();
        let subtree = adapter
            .namespace_get(&NamespacePath::parse("clock").unwrap(), None)
            .expect("system.clock");
        assert_eq!(subtree.backend, "windows/win32-clock+w32tm");
        if let s2_spec::NamespaceValue::Subtree { ref entries } = subtree.value {
            for k in ["utc", "local", "timezone", "ntp_synced", "ntp_server"] {
                assert!(entries.contains_key(k), "missing clock key `{k}`");
            }
        } else {
            panic!("expected Subtree for system.clock");
        }

        let utc = adapter
            .namespace_get(&NamespacePath::parse("clock.utc").unwrap(), None)
            .expect("clock.utc");
        assert!(matches!(
            utc.value,
            s2_spec::NamespaceValue::DateTime { ref value } if value.ends_with('Z')
        ));

        let local = adapter
            .namespace_get(&NamespacePath::parse("clock.local").unwrap(), None)
            .expect("clock.local");
        assert!(matches!(
            local.value,
            s2_spec::NamespaceValue::DateTime { ref value } if value.len() == 25
        ));

        let tz = adapter
            .namespace_get(&NamespacePath::parse("clock.timezone").unwrap(), None)
            .expect("clock.timezone");
        assert!(matches!(
            tz.value,
            s2_spec::NamespaceValue::String { ref value } if !value.is_empty()
        ));

        let plan_tz = adapter
            .namespace_set(
                &NamespacePath::parse("clock.timezone").unwrap(),
                &["UTC".into()],
                None,
                true,
            )
            .expect("dry-run timezone");
        assert_eq!(plan_tz.outcome, "planned_dry_run");
        assert!(plan_tz.elevation_required);
        assert!(plan_tz.native_action.as_deref().unwrap().contains("tzutil /s"));

        let plan_sync_srv = adapter
            .namespace_run(
                &NamespacePath::parse("clock.sync").unwrap(),
                &["time.cloudflare.com".into()],
                true,
            )
            .expect("dry-run clock.sync server");
        assert_eq!(plan_sync_srv.outcome, "planned_dry_run");
        assert!(plan_sync_srv.elevation_required);
        assert_eq!(
            plan_sync_srv.native_action.as_deref(),
            Some("w32tm /config /manualpeerlist:time.cloudflare.com /syncfromflags:manual /update && w32tm /resync")
        );

        let plan_sync_default = adapter
            .namespace_run(&NamespacePath::parse("clock.sync").unwrap(), &[], true)
            .expect("dry-run clock.sync default");
        assert_eq!(plan_sync_default.native_action.as_deref(), Some("w32tm /resync"));
    }

    #[test]
    fn live_wave1_clipboard_reads_and_dry_run_plans() {
        let adapter = WindowsAdapter::new();
        let mimes = adapter
            .namespace_clipboard_mimes()
            .expect("namespace_clipboard_mimes");
        let mime_report = adapter
            .namespace_get(&NamespacePath::parse("clipboard.mime").unwrap(), None)
            .expect("clipboard.mime");
        assert_eq!(mime_report.backend, "windows/win32-clipboard");
        assert_eq!(
            mime_report.sensitivity,
            s2_spec::NamespaceSensitivity::Secret
        );
        if let s2_spec::NamespaceValue::MimeList { entries } = mime_report.value {
            assert_eq!(entries.len(), mimes.len());
        } else {
            panic!("expected MimeList");
        }

        // Read live clipboard (either Blob or Null if empty; never mutates)
        let clip = adapter
            .namespace_get(&NamespacePath::parse("clipboard").unwrap(), None)
            .expect("clipboard get");
        assert_eq!(clip.sensitivity, s2_spec::NamespaceSensitivity::Secret);
        assert!(matches!(
            clip.value,
            s2_spec::NamespaceValue::Blob { .. } | s2_spec::NamespaceValue::Null
        ));

        // Dry-run set & clear must never touch the real clipboard
        let plan_set = adapter
            .namespace_set(
                &NamespacePath::parse("clipboard").unwrap(),
                &[],
                Some(("image/png", &[0x89, b'P', b'N', b'G'])),
                true,
            )
            .expect("dry-run clipboard set");
        assert!(plan_set.dry_run);
        assert_eq!(plan_set.outcome, "planned_dry_run");

        let plan_clear = adapter
            .namespace_run(&NamespacePath::parse("clipboard.clear").unwrap(), &[], true)
            .expect("dry-run clipboard clear");
        assert!(plan_clear.dry_run);
        assert_eq!(plan_clear.outcome, "planned_dry_run");
    }

    #[test]
    fn live_wave1_probe_diagnostic_and_engine_integration() {
        let engine = s2_engine::S2Engine::new(std::sync::Arc::new(WindowsAdapter::new()));
        let adapter = WindowsAdapter::new();

        let devices = adapter.namespace_audio_devices().expect("audio devices");
        let audio = adapter
            .namespace_get(&NamespacePath::parse("system.audio").unwrap(), None)
            .expect("audio");
        let appearance = adapter
            .namespace_get(&NamespacePath::parse("system.appearance").unwrap(), None)
            .expect("appearance");
        let clock = adapter
            .namespace_get(&NamespacePath::parse("system.clock").unwrap(), None)
            .expect("clock");
        let clip_mimes = adapter.namespace_clipboard_mimes().expect("clipboard mimes");

        // Verify audio device friendly names were decoded (not falling back to raw GUIDs unless truly unnamed)
        for dev in &devices {
            assert!(!dev.id.is_empty());
            assert!(
                dev.id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "slug `{}` must be shell-safe lowercase ASCII",
                dev.id
            );
            // Lookup by native_id (via bracket selector, since native_id contains dots)
            let by_native = adapter
                .namespace_get(
                    &NamespacePath::parse(&format!(
                        "system.audio.devices[{}].muted",
                        dev.native_id
                    ))
                    .unwrap(),
                    None,
                )
                .expect("lookup by native_id");
            assert!(matches!(by_native.value, s2_spec::NamespaceValue::Bool { .. }));

            // Lookup by exact friendly name (via NamespacePath item_key)
            let by_name_path = NamespacePath {
                canonical: format!("system.audio.devices/{}.volume", dev.name),
                collection: Some("system.audio.devices".into()),
                item_key: Some(dev.name.clone()),
                member: Some("volume".into()),
            };
            let by_name = adapter
                .namespace_get(&by_name_path, None)
                .expect("lookup by exact friendly name");
            assert!(matches!(by_name.value, s2_spec::NamespaceValue::Float { .. }));
        }

        // Verify S2Engine query integration
        let caps_resp = engine.execute_str("capabilities").expect("s2 capabilities");
        assert!(matches!(caps_resp, s2_engine::S2Response::QueryResult { count, .. } if count >= 18));

        let audio_resp = engine.execute_str("audio").expect("s2 audio");
        assert!(matches!(audio_resp, s2_engine::S2Response::NamespaceRead(_)));

        let devs_resp = engine.execute_str("audio.devices").expect("s2 audio.devices");
        assert!(matches!(devs_resp, s2_engine::S2Response::QueryResult { .. }));

        let app_resp = engine.execute_str("appearance").expect("s2 appearance");
        assert!(matches!(app_resp, s2_engine::S2Response::NamespaceRead(_)));

        let clock_resp = engine.execute_str("clock").expect("s2 clock");
        assert!(matches!(clock_resp, s2_engine::S2Response::NamespaceRead(_)));

        let clip_mime_resp = engine.execute_str("clipboard.mime").expect("s2 clipboard.mime");
        assert!(matches!(clip_mime_resp, s2_engine::S2Response::QueryResult { .. }));

        println!("=== LIVE WAVE-1 PROBE ===");
        println!("audio_devices ({}): {:#?}", devices.len(), devices);
        println!("system.audio: {}", serde_json::to_string(&audio.value).unwrap());
        println!(
            "system.appearance: {}",
            serde_json::to_string(&appearance.value).unwrap()
        );
        println!("system.clock: {}", serde_json::to_string(&clock.value).unwrap());
        println!(
            "system.clipboard.mime ({}): {}",
            clip_mimes.len(),
            serde_json::to_string(&clip_mimes).unwrap()
        );
    }

    #[test]
    fn live_wasapi_loopback_tap_opens_and_stops_cleanly() {
        use futures_util::StreamExt;
        use std::sync::atomic::Ordering;

        let adapter = WindowsAdapter::new();
        let devices = adapter
            .namespace_audio_devices()
            .expect("namespace_audio_devices");
        let Some(default_pb) = devices
            .iter()
            .find(|d| d.direction == AudioDirection::Playback && d.is_default)
        else {
            // Headless Windows VMs (e.g. GitHub Actions) have no active playback endpoint:
            // verify audio capture fails honestly rather than panicking or fabricating audio.
            let (tx, _rx) = broadcast::channel::<Arc<RawAudioChunk>>(4);
            let stop = Arc::new(AtomicBool::new(false));
            assert!(
                adapter
                    .start_audio_capture(None, AudioDirection::Playback, tx, stop)
                    .is_err(),
                "expected honest error when no default playback endpoint exists"
            );
            return;
        };
        assert!(default_pb.channels >= 1);
        assert!(default_pb.sample_rate_hz >= 8_000);
        assert!(!default_pb.layout.is_empty());

        // 1. Direct WASAPI loopback tap lifecycle on default playback endpoint.
        let (tx, mut rx) = broadcast::channel::<Arc<RawAudioChunk>>(16);
        let stop = Arc::new(AtomicBool::new(false));
        let (info, join_handle) = adapter
            .start_audio_capture(None, AudioDirection::Playback, tx, Arc::clone(&stop))
            .expect("start_audio_capture(None, Playback)");

        println!(
            "=== LIVE WASAPI LOOPBACK TAP ===\ndefault_device: {:?}\ncapture_info: {:?}",
            default_pb, info
        );

        assert_eq!(info.device_id, default_pb.id);
        assert_eq!(info.native_channels, default_pb.channels);
        assert_eq!(info.sample_rate_hz, default_pb.sample_rate_hz);
        assert!(info.native_channels >= 1);
        assert!(info.sample_rate_hz >= 8_000);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        let chunk = rt
            .block_on(async { tokio::time::timeout(Duration::from_millis(500), rx.recv()).await })
            .expect("timed out waiting for first RawAudioChunk")
            .expect("broadcast recv failed");
        assert_eq!(chunk.device_id, info.device_id);
        assert_eq!(chunk.sample_rate_hz, info.sample_rate_hz);
        assert_eq!(chunk.native_channels, info.native_channels);
        assert!(!chunk.samples.is_empty());
        assert_eq!(chunk.samples.len() % usize::from(info.native_channels), 0);
        assert!(chunk.samples.iter().all(|s| s.is_finite()));

        let t_stop = std::time::Instant::now();
        stop.store(true, Ordering::SeqCst);
        join_handle
            .join()
            .expect("s2-wasapi-tap thread should exit cleanly");
        assert!(
            t_stop.elapsed() < Duration::from_millis(500),
            "expected WASAPI loopback tap to stop within 500ms, took {:?}",
            t_stop.elapsed()
        );

        // 2. End-to-end S2Engine `watch audio.spectrum bins=8 take 2 every 30ms within 2s`.
        let engine = Arc::new(s2_engine::S2Engine::new(Arc::new(WindowsAdapter::new())));
        let spec = match engine
            .execute_str("watch audio.spectrum bins=8 take 2 every 30ms within 2s")
            .expect("parse watch audio.spectrum")
        {
            s2_engine::S2Response::WatchRequired(spec) => spec,
            other => panic!("expected WatchRequired, got {other:?}"),
        };

        let events = rt.block_on(async {
            let mut stream = engine.watch(spec);
            let mut collected = Vec::new();
            while let Some(item) = stream.next().await {
                collected.push(item.expect("spectrum stream event"));
            }
            collected
        });

        assert_eq!(events.len(), 2, "expected take=2 spectrum frames");
        for ev in &events {
            assert_eq!(ev.domain, "system.audio.spectrum");
            assert_eq!(ev.key, info.device_id);
            let bands = ev.row["bands"]
                .as_array()
                .expect("spectrum frame bands array");
            assert_eq!(bands.len(), 8);
            assert!(ev.row["rms"].as_f64().is_some());
            assert!(ev.row["peak"].as_f64().is_some());
        }
        assert_eq!(
            engine.audio_tap_hub().active_tap_count(),
            0,
            "demand-activated WASAPI tap must tear down when last subscriber drops"
        );
    }

    #[test]
    fn live_display_capabilities_monitors_and_gdi_preview_capture() {
        let adapter = WindowsAdapter::new();

        // 1. Capabilities catalog advertises all 4 display descriptors under `windows/gdi`.
        let caps = adapter.namespace_capabilities();
        for ns in [
            "system.display",
            "system.display.monitors",
            "system.display.capture",
            "system.display.preview",
        ] {
            let desc = caps
                .iter()
                .find(|c| c.namespace == ns)
                .unwrap_or_else(|| panic!("missing display capability descriptor `{ns}`"));
            assert_eq!(desc.backend, "windows/gdi");
        }

        // 2. Enumerate active display monitors on this live Windows desktop.
        let monitors = adapter
            .namespace_display_monitors()
            .expect("namespace_display_monitors");
        assert!(
            !monitors.is_empty(),
            "expected >= 1 active display monitor on Windows host"
        );
        assert_eq!(monitors[0].id, "mon-1");
        for (i, mon) in monitors.iter().enumerate() {
            assert_eq!(mon.id, format!("mon-{}", i + 1));
            assert!(!mon.native_id.is_empty());
            assert!(!mon.name.is_empty());
            assert!(mon.width > 0);
            assert!(mon.height > 0);
            assert!(mon.scale >= 1.0);
        }

        // 3. Capture a fast 320px RGB preview of the primary monitor via Win32 GDI.
        let t0 = std::time::Instant::now();
        let img = adapter
            .capture_display_screenshot(None, DisplayCaptureOptions::preview())
            .expect("capture_display_screenshot(None, preview)");
        let elapsed = t0.elapsed();

        assert_eq!(img.monitor_id, monitors[0].id);
        assert_eq!(img.width, 320.min(monitors[0].width));
        assert!(img.height > 0);
        assert_eq!(img.native_width, monitors[0].width);
        assert_eq!(img.native_height, monitors[0].height);
        assert_eq!(
            img.rgb.len(),
            (img.width as usize) * (img.height as usize) * 3
        );
        assert!(!img.rgb.is_empty());
        assert!(
            elapsed < Duration::from_secs(2),
            "expected fast GDI preview capture, took {elapsed:?}"
        );

        // 4. Explicit `"primary"` and monitor ID matching succeed; unknown monitor returns error.
        let by_id = adapter
            .capture_display_screenshot(Some("mon-1"), DisplayCaptureOptions::preview())
            .expect("capture by mon-1");
        assert_eq!(by_id.monitor_id, "mon-1");
        assert_eq!(by_id.width, img.width);
        assert_eq!(by_id.height, img.height);

        let by_primary = adapter
            .capture_display_screenshot(Some("primary"), DisplayCaptureOptions::default())
            .expect("capture 1:1 BitBlt via primary");
        assert_eq!(by_primary.monitor_id, monitors[0].id);
        assert!(by_primary.width > 0 && by_primary.height > 0);
        assert_eq!(
            by_primary.rgb.len(),
            (by_primary.width as usize) * (by_primary.height as usize) * 3
        );

        let missing = adapter
            .capture_display_screenshot(Some("mon-999"), DisplayCaptureOptions::preview())
            .expect_err("expected error for unknown monitor");
        assert!(
            matches!(missing, S2Error::CapabilityUnavailable { ref reason, .. } if reason.contains("mon-1")),
            "expected CapabilityUnavailable mentioning available monitor mon-1, got {missing:?}"
        );

        // 5. End-to-end S2Engine integration (`display`, `display.monitors`, `get display.preview`).
        let engine = s2_engine::S2Engine::new(Arc::new(WindowsAdapter::new()));
        let disp_resp = engine.execute_str("display").expect("s2 display");
        assert!(matches!(disp_resp, s2_engine::S2Response::NamespaceRead(_)));

        let mons_resp = engine
            .execute_str("display.monitors")
            .expect("s2 display.monitors");
        assert!(matches!(
            mons_resp,
            s2_engine::S2Response::QueryResult { count, .. } if count == monitors.len()
        ));

        let prev_resp = engine
            .execute_str("get display.preview")
            .expect("s2 get display.preview");
        match prev_resp {
            s2_engine::S2Response::NamespaceRead(report) => match report.value {
                s2_spec::NamespaceValue::Blob {
                    mime,
                    bytes,
                    raw_bytes,
                    ..
                } => {
                    assert_eq!(mime, "image/png");
                    assert!(bytes > 8);
                    assert_eq!(&raw_bytes[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
                }
                other => panic!("expected Blob PNG for display.preview, got {other:?}"),
            },
            other => panic!("expected NamespaceRead for get display.preview, got {other:?}"),
        }

        // 6. Display encoder catalog and compression ladder select Windows WIC PNG & JPEG.
        assert_eq!(
            adapter.display_encoders(),
            vec![
                "windows/wic-png".to_owned(),
                "windows/wic-jpeg".to_owned(),
                "rust/deflate-png".to_owned(),
                "rust/raw-png".to_owned(),
            ]
        );
        let ladder_png = s2_engine::display::encode_display_with_ladder(
            &adapter,
            &img,
            DisplayCaptureOptions::preview(),
            false,
        );
        assert_eq!(ladder_png.encoder, "windows/wic-png");
        assert_eq!(ladder_png.mime, "image/png");
        assert_eq!(
            &ladder_png.bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );

        let ladder_jpeg = s2_engine::display::encode_display_with_ladder(
            &adapter,
            &img,
            DisplayCaptureOptions::preview(),
            true,
        );
        assert_eq!(ladder_jpeg.encoder, "windows/wic-jpeg");
        assert_eq!(ladder_jpeg.mime, "image/jpeg");
        assert_eq!(&ladder_jpeg.bytes[..3], &[0xFF, 0xD8, 0xFF]);
        assert_eq!(
            &ladder_jpeg.bytes[ladder_jpeg.bytes.len() - 2..],
            &[0xFF, 0xD9]
        );
    }

    #[test]
    fn live_system_events_capability_and_subscription() {
        let adapter = WindowsAdapter::new();

        // 1. Capabilities catalog advertises `system.events` under `windows/mmdevice+registry`.
        let caps = adapter.namespace_capabilities();
        let ev_desc = caps
            .iter()
            .find(|c| c.namespace == "system.events")
            .expect("missing system.events capability descriptor");
        assert_eq!(ev_desc.backend, "windows/mmdevice+registry");
        assert_eq!(ev_desc.kind, s2_spec::NamespaceKind::Stream);
        assert_eq!(ev_desc.access, s2_spec::NamespaceAccess::Ro);

        // 2. Native Win32 OS event subscription activates lazily without panicking or leaking.
        let rx = adapter.subscribe_system_events();
        assert!(
            rx.is_some(),
            "expected WindowsAdapter::subscribe_system_events() to return Some(_)"
        );
        drop(rx);

        // 3. `wait_namespace_event` respects short timeouts cleanly on monitored and unmonitored namespaces.
        let t0 = std::time::Instant::now();
        let _woke_audio =
            adapter.wait_namespace_event("system.audio.devices", Duration::from_millis(20));
        let _woke_app =
            adapter.wait_namespace_event("system.appearance", Duration::from_millis(20));
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "expected wait_namespace_event to respect short timeouts cleanly"
        );
    }

    #[test]
    fn live_setup_check_returns_valid_windows_report() {
        let adapter = WindowsAdapter::new();
        let report = adapter.setup_check().expect("setup_check");
        assert_eq!(report.os_family, "windows");
        assert_eq!(report.init_system, "scm");
        assert_eq!(report.adapter_id, "windows/win32+dxgi+scm");
        assert!(report.ready_for_core);
        assert!(report.items.iter().any(|i| i.id == "firewall.windows"));
        assert!(report.items.iter().any(|i| i.id == "privileges.uac"));
        assert!(report.items.iter().any(|i| i.id == "media.windows_native"));
        assert!(report.items.iter().any(|i| i.id == "daemon.schtasks"));
    }
}
