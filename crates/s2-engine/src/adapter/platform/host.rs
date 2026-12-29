use super::*;

pub trait HostAdapter {
    /// Cold, zero-hardware-wakeup capability & caller identity lookup.
    fn info(&self) -> AdapterInfo;

    fn host_facts(&self) -> Result<HostFacts, S2Error>;

    fn host_name(&self) -> Result<s2_spec::NamespaceReadReport, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.host.name".into(),
            host: self.info().adapter_id,
            reason: "Host name observation unavailable".into(),
            siblings: vec![],
        })
    }
    fn rename_host(
        &self,
        _name: &crate::intent::HostName,
        _dry: bool,
    ) -> Result<s2_spec::NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.host.name".into(),
            host: self.info().adapter_id,
            reason: "Host rename unavailable".into(),
            siblings: vec![],
        })
    }

    /// Runs a read-only OS-aware setup, firewall, privilege, and readiness inspection.
    ///
    /// Platform adapters override this to report exact host-specific prerequisites (for example,
    /// NixOS declarative `firewall.service`, `ufw`/`firewalld`, `pf`/`ipfw`, Windows Defender
    /// Firewall, `sudo`/`doas`/UAC elevation, optional `ffmpeg`, and daemon/autostart units).
    fn setup_check(&self) -> Result<SetupReport, S2Error> {
        let info = self.info();
        let facts = self.host_facts()?;
        let init = infer_init_system(&info, &facts.os_family);
        Ok(SetupReport::from_items(
            facts.hostname,
            facts.os_family,
            facts.os_version,
            init,
            info.adapter_id,
            info.caller_user,
            info.elevation == ElevationLevel::elevated,
            Vec::new(),
        ))
    }
}
