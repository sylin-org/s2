use crate::*;

impl PackagesAdapter for LinuxAdapter {
    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(packages::detect_package_managers())
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        Ok(suggestions::collect())
    }

    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        packages::list_installed_packages()
    }

    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        packages::list_package_updates()
    }

    fn package_action(
        &self,
        action: &str,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        let host = self.host_label();
        let result = packages::execute_package_action(&host, elevated, action, args, dry_run);
        if !dry_run && matches!(action, "install" | "remove" | "upgrade") {
            // A failed transaction may also have installed some packages.
            *self
                .helpers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::default();
            let mut cache = self
                .ns_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cache.as_ref().is_some_and(|entry| !entry.pinned) {
                *cache = None;
            }
        }
        result
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(packages::read_system_update_status(
            self.init_system,
            &self.update_jobs,
        ))
    }

    fn system_update_check(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        packages::execute_system_update_check(dry_run)
    }

    fn system_update_run(
        &self,
        scope: UpdateScope,
        auto_reboot: bool,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = self.info().elevation.is_privileged();
        let host = self.host_label();
        packages::execute_system_update_run(
            self.init_system,
            &host,
            elevated,
            &self.update_jobs,
            &self.power_scheduler,
            scope,
            auto_reboot,
            dry_run,
        )
    }
}
