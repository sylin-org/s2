#![forbid(unsafe_code)]

mod cmd;
pub mod devices;
pub mod host;
pub mod identity;
pub mod memory;
pub mod metrics;
pub mod namespaces;
pub mod operator;
pub mod packages;
pub mod processes;
pub mod services;
pub mod setup;
mod telemetry;
pub mod sockets;
pub mod storage;
mod suggestions;

use host::CpuTimeSample;
use namespaces::{CachedProbe, FreeBsdNamespaceProbe, TtyAppearanceState};
use s2_engine::{HostFacts, PlatformAdapter, PowerActionScheduler, S2Error, UpdateJobManager};
use s2_spec::{
    AdapterInfo, AudioDeviceRecord, DeviceExport, DeviceRecord, MemoryPool, MetricSample,
    MutationReceipt, NamespaceDescriptor, NamespacePath, NamespaceReadReport, NamespaceReceipt,
    PackageManagerInfo, PackageRecord, PowerStatus, ProcessRecord, ServiceDependency,
    ServiceRecord, ServiceVerb, SessionOverview, SetupReport, SocketBinding, StorageVolume,
    SystemUpdateStatus, UpdateScope, packages_namespace_descriptors, power_namespace_descriptors,
    session_namespace_descriptors, substrate_namespace_descriptors, update_namespace_descriptors,
};
use std::sync::Mutex;
use std::time::Instant;

/// Native `#![forbid(unsafe_code)]` FreeBSD adapter backed by `sysctl`, ZFS ARC & pool dedup,
/// `geom`, `pciconf`, `ifconfig`, `rc.d`, `ps`, `sockstat`, and OSS `/dev/sndstat` + `mixer`.
pub struct FreeBsdAdapter {
    cpu_sample: Mutex<Option<CpuTimeSample>>,
    ns_cache: Mutex<Option<CachedProbe>>,
    tty_appearance: Mutex<TtyAppearanceState>,
    power_scheduler: PowerActionScheduler,
    update_jobs: UpdateJobManager,
}

impl FreeBsdAdapter {
    /// Creates a live FreeBSD adapter with passive, on-demand capability probing.
    pub fn new() -> Self {
        Self {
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
        let mut caps = namespaces::namespace_capabilities(&self.ns_cache);
        let supports_suspend = operator::cached_supports_suspend();
        let (_, restart_supported) = self.substrate_supervisor();
        caps.extend(power_namespace_descriptors(
            operator::POWER_BACKEND,
            supports_suspend,
        ));
        caps.extend(session_namespace_descriptors(
            operator::SESSION_BACKEND,
            false,
        ));
        caps.extend(substrate_namespace_descriptors(
            operator::SUBSTRATE_BACKEND,
            restart_supported,
        ));
        caps.extend(packages_namespace_descriptors(
            packages::PACKAGES_BACKEND,
            true,
            true,
        ));
        caps.extend(update_namespace_descriptors(packages::UPDATE_BACKEND, true));
        caps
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
        operator::execute_power_action(elevated, &self.power_scheduler, action, delay_secs, dry_run)
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(operator::read_session_overview())
    }

    fn session_lock(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: self.host_label(),
            reason: "interactive session locking is not supported on FreeBSD console/SSH hosts"
                .into(),
            siblings: vec!["system.session".into(), "system.session.uptime".into()],
        })
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        operator::detect_substrate_supervisor()
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        operator::execute_substrate_restart(elevated, dry_run)
    }

    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(packages::detect_package_managers())
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        let mut rows = suggestions::hardware();
        if namespaces::probe_host_namespaces().audio != namespaces::AudioBackend::OssMixer
            || cmd::command_in_path("ffmpeg")
        {
            return Ok(rows);
        }
        rows.push(s2_spec::PackageSuggestion {
            id: "media-codecs".into(),
            name: "ffmpeg".into(),
            manager: "pkg".into(),
            category: "media".into(),
            capability: "system.audio.devices".into(),
            benefit: "extend".into(),
            helper: "ffmpeg".into(),
            reason: "OSS audio is present. Add optional external transcoding tools. S² retains its existing mixer capabilities.".into(),
            installable: cmd::command_in_path("pkg"),
        });
        Ok(rows)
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
        packages::execute_package_action(elevated, action, args, dry_run)
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(packages::read_system_update_status(
            &self.power_scheduler,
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
        packages::execute_system_update_run(
            elevated,
            &self.update_jobs,
            scope,
            auto_reboot,
            dry_run,
        )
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
        assert!(caps.iter().any(|c| c.namespace == "system.power"));
        assert!(caps.iter().any(|c| c.namespace == "system.power.reboot"));
        assert!(caps.iter().any(|c| c.namespace == "system.session"));
        assert!(caps.iter().any(|c| c.namespace == "system.session.uptime"));
        assert!(!caps.iter().any(|c| c.namespace == "system.session.lock"));
        assert!(caps.iter().any(|c| c.namespace == "system.substrate"));
        assert!(caps.iter().any(|c| c.namespace == "system.substrate.uptime"));

        let dry_reboot = dyn_ref.power_action("reboot", 5, true).unwrap();
        assert_eq!(dry_reboot.outcome, "planned_dry_run");
        assert_eq!(
            dry_reboot.native_action.as_deref(),
            Some("shutdown -r now")
        );
        assert!(matches!(
            dyn_ref.session_lock(true),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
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
