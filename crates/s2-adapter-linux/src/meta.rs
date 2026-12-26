use crate::*;

impl MetaAdapter for LinuxAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        let facts = self.host_facts()?;
        let mem = self.memory_pools()?;
        let stor = self.storage_volumes().unwrap_or_default();
        Ok(metrics::build_metrics(&facts, &mem, &stor))
    }

    fn subscribe_system_events(&self) -> Option<broadcast::Receiver<SystemEventRecord>> {
        Some(events::LinuxEventHub::global().subscribe())
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        crate::capabilities::namespace_capabilities(&self.ns_cache, self.init_system)
    }
}
