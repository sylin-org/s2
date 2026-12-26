//! Read-only seams for embedders. Full platform adapters automatically implement both.
use super::*;

pub trait HostIdentity {
    fn info(&self) -> AdapterInfo;
    fn host_facts(&self) -> Result<HostFacts, S2Error>;
}

pub trait AuditSource: HostIdentity {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error>;
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error>;
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error>;
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error>;
    fn services(&self) -> Result<Vec<ServiceRecord>, S2Error>;
}

impl<T: PlatformAdapter + ?Sized> HostIdentity for T {
    fn info(&self) -> AdapterInfo {
        PlatformAdapter::info(self)
    }
    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        PlatformAdapter::host_facts(self)
    }
}

impl<T: PlatformAdapter + ?Sized> AuditSource for T {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        PlatformAdapter::memory_pools(self)
    }
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        PlatformAdapter::storage_volumes(self)
    }
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        PlatformAdapter::devices(self)
    }
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        PlatformAdapter::sockets(self)
    }
    fn services(&self) -> Result<Vec<ServiceRecord>, S2Error> {
        PlatformAdapter::services(self, None)
    }
}
