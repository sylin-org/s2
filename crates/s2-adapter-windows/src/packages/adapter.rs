use super::pinned;
use crate::*;
use s2_engine::adapter::{
    SelectedPackageUpdatePlan, UpdateReadback, UpdateTarget, unsupported_updates,
};

impl PackagesAdapter for WindowsAdapter {
    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(packages::detect_package_managers())
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        let mut rows = suggestions::hardware();
        if media::is_ffmpeg_available()
            || !self
                .namespace_audio_devices()
                .is_ok_and(|devices| !devices.is_empty())
        {
            return Ok(rows);
        }
        rows.push(s2_spec::PackageSuggestion {
            id: "media-codecs".into(),
            name: "Gyan.FFmpeg".into(),
            manager: "winget".into(),
            category: "media".into(),
            capability: "system.audio.inventory".into(),
            benefit: "extend".into(),
            helper: "ffmpeg".into(),
            reason: "An audio device is present. FFmpeg adds optional MP3 encoding alongside native codecs.".into(),
            installable: packages::find_winget_exe().is_some(),
        });
        Ok(rows)
    }

    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Ok(packages::list_installed_packages())
    }

    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        let mut rows: Vec<PackageRecord> = pinned(serde_json::json!({"inventory":true}))?;
        if packages::find_winget_exe().is_some() {
            rows.extend(packages::list_package_updates()?);
        }
        Ok(rows)
    }

    fn pinned_update_managers(&self) -> &'static [&'static str] {
        &["wua"]
    }

    fn plan_selected_updates(
        &self,
        targets: &[UpdateTarget],
    ) -> Result<SelectedPackageUpdatePlan, S2Error> {
        if targets.is_empty() || targets.iter().any(|t| t.manager != "wua") {
            return Err(unsupported_updates("windows"));
        }
        pinned(serde_json::json!({"targets":targets}))
    }

    fn install_selected_updates(
        &self,
        plan: &SelectedPackageUpdatePlan,
    ) -> Result<UpdateReadback, S2Error> {
        if plan.targets.is_empty()
            || !plan.blocked.is_empty()
            || plan.targets.iter().any(|t| t.manager != "wua")
        {
            return Err(unsupported_updates("windows"));
        }
        pinned(serde_json::json!({"execute":plan}))
    }

    fn package_action(
        &self,
        action: &str,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        packages::execute_package_action(elevated, action, args, dry_run)
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(packages::read_system_update_status(
            &self.power_scheduler,
            &self.update_jobs,
        ))
    }

    fn system_update_check(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        packages::execute_system_update_check(elevated, dry_run)
    }

    fn system_update_run(
        &self,
        scope: UpdateScope,
        auto_reboot: bool,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        packages::execute_system_update_run(
            elevated,
            &self.update_jobs,
            scope,
            auto_reboot,
            dry_run,
        )
    }
}
