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

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        services::execute_service_verb(id, verb, dry_run, elevated)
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
