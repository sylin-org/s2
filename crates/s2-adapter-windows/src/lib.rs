//! Native Windows OS adapter for S².
//!
//! Uses direct Win32, DXGI 1.4, SetupAPI/CfgMgr32, IP Helper, Toolhelp32, and Service Control
//! Manager APIs via the Windows crate. Lifecycle, package and task operations also use native command-line helpers.

#[cfg(windows)]
mod appearance;
#[cfg(any(test, not(windows)))]
use s2_engine::MetaAdapter;
#[cfg(not(windows))]
use s2_spec::MetricSample;
#[cfg(all(test, windows))]
use s2_spec::NamespacePath;
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod battery;
#[cfg(windows)]
mod battery_ffi;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod clock;
#[cfg(windows)]
mod console;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod devices;
#[cfg(windows)]
mod diagnostics;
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
mod lifecycle;
#[cfg(windows)]
pub mod local_relay;
#[cfg(windows)]
mod media;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod meta;
#[cfg(windows)]
mod packages;
#[cfg(windows)]
mod power;
#[cfg(windows)]
mod processes;
#[cfg(windows)]
mod runtime;
#[cfg(windows)]
mod services;
#[cfg(windows)]
mod session;
#[forbid(unsafe_code)]
pub mod setup;
#[cfg(windows)]
mod sockets;
#[cfg(windows)]
mod storage;
#[cfg(windows)]
mod substrate;
#[cfg(windows)]
mod suggestions;
#[cfg(windows)]
mod system_name;
#[cfg(windows)]
mod thermal;
#[cfg(windows)]
mod win32_util;

#[cfg(windows)]
use s2_engine::{
    AudioCaptureInfo, AudioEncoderSession, DisplayCaptureSession, EncodedDisplayImage,
    HardwareAccel, MediaFileOpenOptions, MediaFileProbe, MediaFileReaderSession,
    PowerActionScheduler, RawAudioChunk, RawDisplayImage, UpdateJobManager, VideoEncodeOptions,
    VideoEncoderSession,
};
use s2_engine::{
    ComputeAdapter, DesktopAdapter, DeviceAdapter, HostAdapter, HostFacts, NetworkAdapter,
    PackagesAdapter, PowerAdapter, RuntimeAdapter, S2Error, StorageAdapter,
};
use s2_spec::{
    AdapterInfo, DeviceExport, DeviceRecord, MemoryPool, ProcessRecord, ServiceDependency,
    ServiceRecord, SocketBinding, StorageVolume,
};
#[cfg(windows)]
use s2_spec::{
    AudioDirection, DisplayCaptureOptions, NamespaceReceipt, PackageManagerInfo, PackageRecord,
    ServiceVerb, SessionOverview, SetupReport, SystemUpdateStatus, UpdateScope,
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

#[cfg(windows)]
const HOST_LABEL: &str = "windows";
#[cfg(windows)]
fn elapsed_ms(t0: std::time::Instant) -> u64 {
    t0.elapsed().as_millis().min(u64::MAX as u128) as u64
}

/// Native Windows implementation of [`s2_engine::SystemAdapter`].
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
    #[cfg(windows)]
    pub fn with_foreground_actions(mut self) -> Self {
        self.power_scheduler = PowerActionScheduler::foreground();
        self.update_jobs = UpdateJobManager::foreground();
        self
    }

    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(windows)]
impl HostAdapter for WindowsAdapter {
    fn host_name(&self) -> Result<s2_spec::NamespaceReadReport, S2Error> {
        Ok(system_name::get_system_name_report())
    }
    fn rename_host(
        &self,
        name: &s2_engine::intent::HostName,
        dry: bool,
    ) -> Result<s2_spec::NamespaceReceipt, S2Error> {
        system_name::set_system_name(name, dry)
    }

    fn info(&self) -> AdapterInfo {
        identity::adapter_info()
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        host::collect_host_facts(&self.cpu_sampler)
    }

    fn setup_check(&self) -> Result<SetupReport, S2Error> {
        let info = self.info();
        let facts = self.host_facts()?;
        Ok(setup::collect_windows_setup(&info, &facts))
    }
}

#[cfg(windows)]
impl ComputeAdapter for WindowsAdapter {
    fn gpu_acceleration(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        self.diagnostics_for("acceleration")
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        memory::collect_memory_pools()
    }
}

#[cfg(windows)]
impl StorageAdapter for WindowsAdapter {
    fn drive_health(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        self.diagnostics_for("storage")
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        storage::collect_storage_volumes()
    }
}

#[cfg(windows)]
impl DeviceAdapter for WindowsAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        devices::collect_devices()
    }
}

#[cfg(windows)]
impl NetworkAdapter for WindowsAdapter {
    fn wol_nics(&self) -> Result<Vec<s2_spec::WolNicInfo>, S2Error> {
        Ok(self.power_status()?.wol_nics)
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        sockets::collect_sockets()
    }
}

#[cfg(not(windows))]
mod unsupported;

#[cfg(all(test, windows))]
mod tests;
