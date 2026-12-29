use crate::*;

impl RuntimeAdapter for LinuxAdapter {
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::read_services(self.init_system, point_key, elevated)
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::read_service_dependencies(self.init_system, elevated)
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
        Ok(services::operation(self.init_system, svc, verb, impact))
    }

    fn service_operation(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
    ) -> Result<s2_engine::adapter::ServiceOperation, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        Ok(services::operation(
            self.init_system,
            svc,
            verb,
            services::compute_service_impact(self.init_system, &svc.id, verb, elevated),
        ))
    }
    fn service_readback_matches(
        &self,
        before: &ServiceRecord,
        after: &ServiceRecord,
        verb: ServiceVerb,
    ) -> bool {
        if self.init_system == InitSystem::Shepherd {
            services::shepherd::matches_readback(before, after, verb)
        } else {
            before.binary_path == after.binary_path
        }
    }

    fn dispatch_service(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
    ) -> s2_engine::adapter::ServiceDispatch {
        services::dispatch(self.init_system, svc, verb)
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(crate::session::read_session_overview(self.init_system))
    }

    fn session_lock(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        crate::session::execute_session_lock(self.init_system, dry_run)
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        crate::substrate::detect_substrate_supervisor(self.init_system)
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        crate::substrate::restart(self.init_system, elevated, dry_run, self.one_shot)
    }
}
