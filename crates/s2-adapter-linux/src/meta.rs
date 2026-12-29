use crate::*;

impl MetaAdapter for LinuxAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        s2_engine::adapter::standard_metrics(self)
    }

    fn subscribe_system_events(&self) -> Option<broadcast::Receiver<SystemEventRecord>> {
        Some(events::LinuxEventHub::global().subscribe())
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        crate::capabilities::namespace_capabilities(&self.ns_cache, self.init_system)
    }
}
