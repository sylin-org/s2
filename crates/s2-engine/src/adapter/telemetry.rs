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

impl<T: HostAdapter + ?Sized> HostIdentity for T {
    fn info(&self) -> AdapterInfo {
        HostAdapter::info(self)
    }
    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        HostAdapter::host_facts(self)
    }
}

impl<T: ?Sized> AuditSource for T
where
    T: ComputeAdapter + StorageAdapter + DeviceAdapter + NetworkAdapter + RuntimeAdapter,
{
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        ComputeAdapter::memory_pools(self)
    }
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        StorageAdapter::storage_volumes(self)
    }
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        DeviceAdapter::devices(self)
    }
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        NetworkAdapter::sockets(self)
    }
    fn services(&self) -> Result<Vec<ServiceRecord>, S2Error> {
        RuntimeAdapter::services(self, None)
    }
}
