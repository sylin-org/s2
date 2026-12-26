use crate::*;

impl MetaAdapter for FreeBsdAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        let facts = self.host_facts()?;
        let mem = self.memory_pools()?;
        let stor = self.storage_volumes().unwrap_or_default();
        Ok(metrics::build_metrics(&facts, &mem, &stor))
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        let mut caps = crate::capabilities::namespace_capabilities(&self.ns_cache);
        let supports_suspend = crate::power::cached_supports_suspend();
        let (_, restart_supported) = self.substrate_supervisor();
        caps.extend(power_namespace_descriptors(
            crate::power::POWER_BACKEND,
            supports_suspend,
        ));
        caps.extend(session_namespace_descriptors(
            crate::session::SESSION_BACKEND,
            false,
        ));
        caps.extend(substrate_namespace_descriptors(
            crate::substrate::SUBSTRATE_BACKEND,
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
}
