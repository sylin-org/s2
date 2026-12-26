use crate::*;

impl PackagesAdapter for FreeBsdAdapter {
    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(packages::detect_package_managers())
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        let mut rows = suggestions::hardware();
        if crate::probe::probe_host_namespaces().audio != crate::probe::AudioBackend::OssMixer
            || cmd::command_in_path("ffmpeg")
        {
            return Ok(rows);
        }
        rows.push(s2_spec::PackageSuggestion {
            id: "media-codecs".into(),
            name: "ffmpeg".into(),
            manager: "pkg".into(),
            category: "media".into(),
            capability: "system.audio.inventory".into(),
            benefit: "extend".into(),
            helper: "ffmpeg".into(),
            reason: "OSS audio is present. Add optional external transcoding tools. S² retains its existing mixer capabilities.".into(),
            installable: cmd::command_in_path("pkg"),
        });
        Ok(rows)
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
        packages::execute_package_action(elevated, action, args, dry_run)
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(packages::read_system_update_status(
            &self.power_scheduler,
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
        packages::execute_system_update_run(
            elevated,
            &self.update_jobs,
            scope,
            auto_reboot,
            dry_run,
        )
    }
}
