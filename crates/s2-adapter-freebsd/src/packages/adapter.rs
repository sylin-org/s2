use crate::*;

impl PackagesAdapter for FreeBsdAdapter {
    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(packages::detect_package_managers())
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        let mut rows = suggestions::hardware();
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let x11 = !wayland && std::env::var("DISPLAY").is_ok_and(|v| v.starts_with(':'));
        if (wayland || x11) && crate::clipboard::provider().is_none() {
            rows.push(s2_spec::PackageSuggestion {
                id: "desktop-clipboard".into(),
                name: if wayland { "wl-clipboard" } else { "xclip" }.into(),
                helper: if wayland { "wl-paste" } else { "xclip" }.into(),
                manager: "pkg".into(),
                category: "media".into(),
                capability: "system.clipboard.content".into(),
                benefit: "extend".into(),
                reason: "Read clipboard data on request in this signed-in desktop session.".into(),
                installable: cmd::command_in_path("pkg"),
            });
        }
        if wayland && s2_media::ffmpeg::process::executable("grim").is_none() {
            rows.push(s2_spec::PackageSuggestion {
                id: "display-grim".into(),
                name: "grim".into(),
                helper: "grim".into(),
                manager: "pkg".into(),
                category: "media".into(),
                capability: "system.display.capture".into(),
                benefit: "extend".into(),
                reason: "Capture a display on request if the compositor supports screencopy."
                    .into(),
                installable: cmd::command_in_path("pkg"),
            });
        }
        if s2_media::ffmpeg::process::executable("ffmpeg").is_some() {
            return Ok(rows);
        }
        rows.push(s2_spec::PackageSuggestion {
            id: "media-codecs".into(),
            name: "ffmpeg".into(),
            manager: "pkg".into(),
            category: "media".into(),
            capability: "system.media.pipeline".into(),
            benefit: "extend".into(),
            helper: "ffmpeg".into(),
            reason: "Enable file transcoding and encoding. Recording still needs a real OSS input."
                .into(),
            installable: cmd::command_in_path("pkg"),
        });
        Ok(rows)
    }

    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        packages::list_installed_packages()
    }

    fn selected_update_inventory(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Err(s2_engine::adapter::unsupported_updates("pkg"))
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
