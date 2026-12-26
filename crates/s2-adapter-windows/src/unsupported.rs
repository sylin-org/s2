use super::*;

impl HostAdapter for WindowsAdapter {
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
}

impl ComputeAdapter for WindowsAdapter {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }
}

impl StorageAdapter for WindowsAdapter {
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }
}

impl DeviceAdapter for WindowsAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }
}

impl RuntimeAdapter for WindowsAdapter {
    fn services(&self, _point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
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

impl NetworkAdapter for WindowsAdapter {
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }
}

impl PowerAdapter for WindowsAdapter {}

impl PackagesAdapter for WindowsAdapter {}

impl DesktopAdapter for WindowsAdapter {}

impl MetaAdapter for WindowsAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Err(S2Error::Adapter("WindowsAdapter requires Windows".into()))
    }
}

impl s2_engine::MediaAdapter for WindowsAdapter {
    fn media_host(&self) -> String {
        self.info().adapter_id
    }
}
