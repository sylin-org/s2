use super::*;

pub trait HostAdapter {
    /// Cold, zero-hardware-wakeup capability & caller identity lookup.
    fn info(&self) -> AdapterInfo;

    fn host_facts(&self) -> Result<HostFacts, S2Error>;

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
