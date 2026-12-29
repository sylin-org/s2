use super::pinned;
use crate::*;
use s2_engine::adapter::{
    SelectedPackageUpdatePlan, UpdateReadback, UpdateTarget, unsupported_updates,
};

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

    fn pinned_update_managers(&self) -> &'static [&'static str] {
        &["apt"]
    }

    fn plan_selected_updates(
        &self,
        targets: &[UpdateTarget],
    ) -> Result<SelectedPackageUpdatePlan, S2Error> {
        if targets.is_empty() || targets.iter().any(|t| t.manager != "apt") {
            return Err(unsupported_updates("linux"));
        }
        pinned(serde_json::json!({"targets":targets}))
    }

    fn install_selected_updates(
        &self,
        plan: &SelectedPackageUpdatePlan,
    ) -> Result<UpdateReadback, S2Error> {
        if plan.targets.is_empty()
            || !plan.blocked.is_empty()
            || plan.targets.iter().any(|t| t.manager != "apt")
        {
            return Err(unsupported_updates("linux"));
        }
        pinned(serde_json::json!({"execute":plan}))
    }
    fn selected_update_inventory(&self) -> Result<Vec<PackageRecord>, S2Error> {
        let signals = packages::probe_package_signals();
        let managers = packages::detect_package_managers_from_signals(&signals);
        if !signals.has_python_apt || !managers.iter().any(|p| p.name == "apt") {
            let manager = match managers.first().map(|p| p.name.as_str()) {
                None | Some("flatpak")
                    if self.init_system == crate::identity::InitSystem::Shepherd
                        && std::path::Path::new("/run/current-system/profile/bin/guix")
                            .is_file() =>
                {
                    "guix"
                }
                Some("apt") => "apt without python3-apt",
                Some(name) => name,
                None => "Linux",
            };
            return Err(unsupported_updates(manager));
        }
        self.namespace_package_updates()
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
