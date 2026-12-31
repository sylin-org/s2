use super::*;

pub trait RuntimeAdapter: HostAdapter {
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error>;

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Err(S2Error::Adapter(
            "Service dependency data unavailable".into(),
        ))
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error>;

    fn service_operation(
        &self,
        svc: &ServiceRecord,
        _verb: ServiceVerb,
    ) -> Result<ServiceOperation, S2Error> {
        Err(S2Error::Adapter(format!(
            "No service control for {}",
            svc.id
        )))
    }

    /// Selection preflight computes impact from one shared inventory and graph.
    fn service_operation_with_impact(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
        impact: s2_spec::ServiceImpactPlan,
    ) -> Result<ServiceOperation, S2Error> {
        let mut op = self.service_operation(svc, verb)?;
        op.impact = impact;
        Ok(op)
    }

    /// Called only for an exact service ID after dispatch. A process-derived
    /// executable can disappear when a manager stops its last process.
    fn service_readback_matches(
        &self,
        before: &ServiceRecord,
        after: &ServiceRecord,
        _verb: ServiceVerb,
    ) -> bool {
        before.binary_path == after.binary_path
    }

    fn dispatch_service(&self, _svc: &ServiceRecord, _verb: ServiceVerb) -> ServiceDispatch {
        Err(ServiceFailure::Dispatch(
            "Service dispatch unavailable".into(),
        ))
    }

    /// Waits up to `timeout` for a native service state change notification (or sleeps `timeout`).
    /// Returns `true` if woken early by an OS event notification.
    fn wait_service_event(&self, timeout: Duration) -> bool {
        std::thread::sleep(timeout);
        false
    }

    /// Reads active interactive sessions and `session.uptime` (`system.session`).
    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session".into(),
            host: self.info().adapter_id,
            reason: "interactive session inspection is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Locks the active interactive workstation session (`system.session.lock`).
    fn session_lock(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: self.info().adapter_id,
            reason: "interactive session locking is not supported on this host".into(),
            siblings: Vec::new(),
        })
    }

    /// Reports the detected init supervisor managing the S² daemon and whether `substrate.restart` is supported.
    fn substrate_supervisor(&self) -> (String, bool) {
        ("foreground".into(), false)
    }

    /// Restarts the S² substrate daemon cleanly via its OS supervisor (`system.substrate.restart`).
    fn substrate_restart(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: self.info().adapter_id,
            reason: "S² is running in foreground mode without a managed OS supervisor".into(),
            siblings: Vec::new(),
        })
    }
}
