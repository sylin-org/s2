use super::*;

impl RuntimeAdapter for WindowsAdapter {
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let elevated = identity::is_process_token_elevated();
        services::collect_services(point_key, elevated)
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        services::collect_service_dependencies()
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        processes::collect_processes()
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
        let elevated = identity::is_process_token_elevated();
        Ok(services::prepare(svc, verb, elevated))
    }
    fn dispatch_service(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
    ) -> s2_engine::adapter::ServiceDispatch {
        services::dispatch(svc, verb)
    }

    fn wait_service_event(&self, timeout: Duration) -> bool {
        services::wait_scm_event(timeout)
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(session::read_session_overview())
    }

    fn session_lock(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        session::execute_session_lock(dry_run)
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        substrate::detect_substrate_supervisor()
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        substrate::execute_substrate_restart(elevated, dry_run)
    }
}
