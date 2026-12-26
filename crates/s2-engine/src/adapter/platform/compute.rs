use super::*;

pub trait ComputeAdapter: HostAdapter {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error>;

    fn gpu_acceleration(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.compute.gpu.acceleration".into(),
            host: self.info().adapter_id,
            reason: "This observation is unavailable on this adapter".into(),
            siblings: Vec::new(),
        })
    }
}
