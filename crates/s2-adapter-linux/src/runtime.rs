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

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::execute_service_verb(self.init_system, id, verb, dry_run, elevated)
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
        crate::substrate::execute_substrate_restart(self.init_system, elevated, dry_run)
    }
}
