use crate::*;

impl PowerAdapter for LinuxAdapter {
    fn thermal_readings(&self) -> Vec<s2_spec::ThermalReading> {
        heat::thermal()
    }

    fn last_battery_presence(&self) -> Option<s2_spec::HistoricalSignal> {
        crate::battery::last_battery_presence()
    }

    fn power_snapshot(
        &self,
    ) -> Result<
        (
            s2_spec::PowerTelemetry,
            Option<Vec<s2_spec::BatteryReading>>,
        ),
        S2Error,
    > {
        Ok(crate::battery::snapshot())
    }

    fn batteries(&self) -> Option<Vec<s2_spec::BatteryReading>> {
        crate::battery::batteries()
    }

    fn power_telemetry(&self) -> Result<Vec<s2_spec::PowerTelemetry>, S2Error> {
        Ok(vec![crate::battery::power()])
    }

    fn diagnostics(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Ok(crate::thermal::diagnostics())
    }

    fn power_inhibitors(&self) -> Result<Vec<s2_spec::PowerInhibitor>, S2Error> {
        crate::power::history::power_inhibitors().ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: "system.power.inhibitors".into(), host: self.info().adapter_id,
            reason: "Cannot read login1 inhibitors. Check busctl, system bus access and logind or elogind.".into(),
            siblings: vec!["system.power.telemetry".into()],
        })
    }

    fn power_history(&self) -> Result<Vec<s2_spec::PowerEvent>, S2Error> {
        crate::power::history::power_history().ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: "system.power.history".into(), host: self.info().adapter_id,
            reason: "The OS source is unavailable, access is restricted, or its output was not recognized".into(),
            siblings: vec!["system.power.telemetry".into()],
        })
    }

    fn power_status(&self) -> Result<PowerStatus, S2Error> {
        Ok(crate::power::read_power_status(&self.power_scheduler))
    }

    #[cfg(target_os = "linux")]
    fn power_policy(
        &self,
        request: s2_engine::power_policy::Request,
    ) -> Result<s2_spec::context::power::PowerPolicyReport, S2Error> {
        super::policy::execute(request)
    }

    fn power_action(
        &self,
        action: &str,
        delay_secs: u64,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        crate::power::execute_with_lifetime(
            self.init_system,
            elevated,
            &self.power_scheduler,
            action,
            delay_secs,
            dry_run,
            self.foreground_suspend,
        )
    }
}
