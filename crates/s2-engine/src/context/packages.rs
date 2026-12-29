use super::*;

pub(super) fn validate_intent(path: &NamespacePath, args: &[String]) -> Result<(), S2Error> {
    let invalid = |message| S2Error::Parse {
        message,
        hint: format!("Use s2 describe {}", path.canonical),
    };
    match path.canonical.as_str() {
        "system.package.suggestion.install" if args.is_empty() => return Err(invalid(
            "Expected explicit suggestion IDs or suggestions where installable=true plan install"
                .into(),
        )),
        "system.update.install" => {
            s2_spec::parse_update_run_args(args).map_err(invalid)?;
        }
        "system.package.install" | "system.package.remove" => {
            if args.is_empty() {
                return Err(invalid("Expected at least one package name".into()));
            }
            for name in args {
                s2_spec::validate_package_name(name).map_err(invalid)?;
            }
        }
        "system.package.refresh" | "system.package.upgrade" if !args.is_empty() => {
            return Err(invalid("This action takes no arguments".into()));
        }
        _ => {}
    }
    Ok(())
}

impl S2Engine {
    pub(super) fn run_packages(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        match path.canonical.as_str() {
            "system.package.suggestion.install" => {
                suggestions::install(self.adapter.as_ref(), args, dry)
            }
            "system.update.check" => self.adapter.system_update_check(dry),
            "system.update.install" => {
                let (scope, auto_reboot) =
                    s2_spec::parse_update_run_args(args).map_err(|message| S2Error::Parse {
                        message,
                        hint: "Try `s2 update plan install scope=all`.".into(),
                    })?;
                self.adapter.system_update_run(scope, auto_reboot, dry)
            }
            other => self.adapter.package_action(
                other
                    .strip_prefix("system.package.")
                    .ok_or_else(|| missing(path))?,
                args,
                dry,
            ),
        }
        .map(S2Response::NamespaceReceipt)
        .map_err(|e| self.enrich_capability_unavailable(e))
    }

    pub(super) fn read_packages(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.package.manager.inventory" => rows(
                self.caller_ring,
                path,
                &self.adapter.package_managers()?,
                q,
                details,
            ),
            "system.update" => self.execute_system_update_get(path),
            "system.package.inventory" => rows(
                self.caller_ring,
                path,
                &self.adapter.namespace_packages()?,
                q,
                details,
            ),
            "system.package.updates" => rows(
                self.caller_ring,
                path,
                &self.adapter.namespace_package_updates()?,
                q,
                details,
            ),
            "system.package.suggestion.inventory" => rows(
                self.caller_ring,
                path,
                &self.adapter.package_suggestions()?,
                q,
                details,
            ),

            _ => Err(err(path, "Unsupported read")),
        }
    }
    fn execute_system_update_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let status = self
            .adapter
            .system_update_status()
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let mut entries = std::collections::BTreeMap::new();
        entries.insert(
            "auto_update_enabled".into(),
            serde_json::json!(status.auto_update_enabled),
        );
        entries.insert(
            "auto_update_schedule".into(),
            serde_json::json!(status.auto_update_schedule),
        );
        entries.insert("state".into(), serde_json::json!(status.state));
        entries.insert(
            "last_run_at_ms".into(),
            serde_json::json!(status.last_run_at_ms),
        );
        entries.insert(
            "last_outcome".into(),
            serde_json::json!(status.last_outcome),
        );
        entries.insert("tracks".into(), serde_json::json!(status.tracks));
        entries.insert(
            "pending_software_count".into(),
            serde_json::json!(status.pending_software_count),
        );
        entries.insert(
            "pending_security_count".into(),
            serde_json::json!(status.pending_security_count),
        );
        entries.insert(
            "pending_firmware_count".into(),
            serde_json::json!(status.pending_firmware_count),
        );
        entries.insert(
            "firmware_updates".into(),
            serde_json::json!(status.firmware_updates),
        );
        entries.insert(
            "reboot_required".into(),
            serde_json::json!(status.reboot_required),
        );
        entries.insert(
            "supports_run".into(),
            serde_json::json!(status.supports_run),
        );
        entries.insert("detail".into(), serde_json::json!(status.detail));
        entries.insert("active_job".into(), serde_json::json!(status.active_job));
        self.read_report(path, NamespaceValue::Subtree { entries })
    }
}
