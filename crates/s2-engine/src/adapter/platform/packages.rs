use super::*;

pub trait PackagesAdapter: HostAdapter {
    /// Detects available OS package managers and their paradigm (`system.package.manager.inventory`).
    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.package.manager.inventory".into(),
            host: self.info().adapter_id,
            reason: "package manager introspection is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Enumerates installed software packages (`system.package.inventory`).
    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.package.inventory".into(),
            host: self.info().adapter_id,
            reason: "software package inventory is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Optional, read-only helper recommendations. No probes are required of an adapter.
    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        Ok(Vec::new())
    }

    /// Enumerates pending software package upgrades (`system.package.updates`, strictly read-only).
    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.package.updates".into(),
            host: self.info().adapter_id,
            reason: "pending package update enumeration is not implemented by this host adapter"
                .into(),
            siblings: Vec::new(),
        })
    }

    /// Executes or dry-run plans a package manager action (`refresh`, `upgrade`, `install`, `remove`).
    fn package_action(
        &self,
        action: &str,
        _args: &[String],
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.package.{action}"),
            host: self.info().adapter_id,
            reason: format!("package action `{action}` is not supported by this host adapter"),
            siblings: Vec::new(),
        })
    }

    /// Reads whole-machine auto-update status, firmware/software counts, and active job (`system.update`).
    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update".into(),
            host: self.info().adapter_id,
            reason: "system update orchestration is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Checks for pending software & firmware updates without mutating installed state (`system.update.check`).
    fn system_update_check(&self, _dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.check".into(),
            host: self.info().adapter_id,
            reason: "system update check is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }

    /// Triggers or dry-run plans an asynchronous whole-machine software + firmware update (`system.update.apply`).
    fn system_update_run(
        &self,
        _scope: UpdateScope,
        _auto_reboot: bool,
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.apply".into(),
            host: self.info().adapter_id,
            reason: "system update execution is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }
}
