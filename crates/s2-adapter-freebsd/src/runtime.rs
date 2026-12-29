use crate::*;

impl RuntimeAdapter for FreeBsdAdapter {
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::read_services(point_key, elevated)
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        services::read_service_dependencies()
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        processes::read_processes()
    }

    fn service_operation_with_impact(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
        impact: s2_spec::ServiceImpactPlan,
    ) -> Result<s2_engine::adapter::ServiceOperation, S2Error> {
        Ok(services::operation(svc, verb, impact))
    }

    fn service_operation(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
    ) -> Result<s2_engine::adapter::ServiceOperation, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        Ok(services::prepare(svc, verb, elevated))
    }
    fn dispatch_service(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
    ) -> s2_engine::adapter::ServiceDispatch {
        services::dispatch(svc, verb)
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(crate::session::read_session_overview())
    }

    fn session_lock(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: self.host_label(),
            reason: "interactive session locking is not supported on FreeBSD console/SSH hosts"
                .into(),
            siblings: vec!["system.session".into(), "system.session.uptime".into()],
        })
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        crate::substrate::detect_substrate_supervisor()
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        crate::substrate::execute_substrate_restart(elevated, dry_run)
    }
}
