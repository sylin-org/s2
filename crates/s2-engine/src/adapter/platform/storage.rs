use super::*;

pub trait StorageAdapter: HostAdapter {
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error>;

    fn drive_health(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.storage.drive.health".into(),
            host: self.info().adapter_id,
            reason: "This observation is unavailable on this adapter".into(),
            siblings: Vec::new(),
        })
    }
}
