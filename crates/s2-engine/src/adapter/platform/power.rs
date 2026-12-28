use super::*;

pub trait PowerAdapter: HostAdapter {
    fn power_policy(
        &self,
        _request: crate::power_policy::Request,
    ) -> Result<s2_spec::context::power::PowerPolicyReport, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.policy".into(),
            host: self.info().adapter_id,
            reason: "No native unattended power policy provider".into(),
            siblings: vec![],
        })
    }

    /// Sensor-only collection. Never launch storage or media probes for placement.
    fn thermal_readings(&self) -> Vec<s2_spec::ThermalReading> {
        Vec::new()
    }

    /// Optional, timestamped OS observation from this boot. Only queried for details.
    fn last_battery_presence(&self) -> Option<s2_spec::HistoricalSignal> {
        None
    }

    /// Collect the host summary and packs from a single provider observation.
    fn power_snapshot(
        &self,
    ) -> Result<
        (
            s2_spec::PowerTelemetry,
            Option<Vec<s2_spec::BatteryReading>>,
        ),
        S2Error,
    > {
        let power = self
            .power_telemetry()?
            .into_iter()
            .next()
            .ok_or_else(|| S2Error::Adapter("Power observation unavailable".into()))?;
        Ok((power, self.batteries()))
    }

    fn batteries(&self) -> Option<Vec<s2_spec::BatteryReading>> {
        None
    }

    /// Read-only readiness assessment from this adapter's observed evidence.
    fn power_readiness(&self) -> Result<s2_spec::PowerReadiness, S2Error> {
        crate::readiness::observe(self)
    }

    /// Current power source, plan, battery estimates and sleep availability.
    fn power_telemetry(&self) -> Result<Vec<s2_spec::PowerTelemetry>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.telemetry".into(),
            host: self.info().adapter_id,
            reason: "Host diagnostics unavailable on this adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// On-demand sensor readings, drive health, energy counters and video profiles.
    fn diagnostics(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.diagnostics".into(),
            host: self.info().adapter_id,
            reason: "Host diagnostics unavailable on this adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Restrict a combined provider observation before passing rows to a context.
    fn diagnostics_for(&self, category: &str) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        let mut rows = self.diagnostics()?;
        rows.retain(|row| row.category == category);
        Ok(rows)
    }

    /// Active sleep, idle and shutdown requests, grouped by effect and holder class.
    fn power_inhibitors(&self) -> Result<Vec<s2_spec::PowerInhibitor>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.inhibitors".into(),
            host: self.info().adapter_id,
            reason: "This power observation is unavailable on this adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Recent boot and shutdown evidence, newest records first.
    fn power_history(&self) -> Result<Vec<s2_spec::PowerEvent>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power.history".into(),
            host: self.info().adapter_id,
            reason: "This power observation is unavailable on this adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Reads host power status, reboot-required indicators, WoL NIC inventory, and pending actions (`system.power`).
    fn power_status(&self) -> Result<PowerStatus, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.power".into(),
            host: self.info().adapter_id,
            reason: "power status inspection is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Executes or dry-run plans a host power action (`reboot`, `shutdown`, `suspend`, `cancel`).
    fn power_action(
        &self,
        action: &str,
        _delay_secs: u64,
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.power.{action}"),
            host: self.info().adapter_id,
            reason: format!("power action `{action}` is not supported by this host adapter"),
            siblings: Vec::new(),
        })
    }
}
