use super::*;

use serde::{Deserialize, Serialize};

/// A native identity and its exact before/after versions. WUA uses the
/// applicability state and revision of a particular UpdateID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTarget {
    pub manager: String,
    pub name: String,
    pub arch: String,
    pub origin: String,
    pub installed_version: String,
    pub candidate_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedPackageUpdatePlan {
    pub targets: Vec<UpdateTarget>,
    /// Exact native dependency pins outside the selected roots.
    pub dependencies: Vec<String>,
    pub blocked: Vec<String>,
    /// None means the native installer cannot establish this in advance.
    pub reboot_required: Option<bool>,
    /// Repository fingerprints or ordered bundle identities checked again
    /// by the native provider immediately before dispatch.
    pub proof: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateReadback {
    /// Observed installed version per target in the same order. Missing
    /// observations and mismatches never count as successful installs.
    pub versions: Vec<Option<String>>,
    pub reboot_required: Option<bool>,
}

pub fn unsupported_updates(manager: &str) -> S2Error {
    S2Error::CapabilityUnavailable {
        namespace: "system.package.updates.install".into(),
        host: manager.into(),
        reason: format!(
            "unsupported_backend: {manager} cannot prove exact versions and dependency closure"
        ),
        siblings: vec!["system.package.updates".into()],
    }
}

pub trait PackagesAdapter: HostAdapter {
    /// Native managers with an exact version and dependency proof path.
    fn pinned_update_managers(&self) -> &'static [&'static str] {
        &[]
    }

    /// Must be a complete snapshot. A provider without measurable pending
    /// candidates must refuse rather than return an empty list.
    fn selected_update_inventory(&self) -> Result<Vec<PackageRecord>, S2Error> {
        self.namespace_package_updates()
    }

    fn plan_selected_updates(
        &self,
        targets: &[UpdateTarget],
    ) -> Result<SelectedPackageUpdatePlan, S2Error> {
        Err(unsupported_updates(
            targets.first().map_or("unknown", |t| &t.manager),
        ))
    }

    /// Reprove the plan natively, dispatch once and read back exact versions.
    fn install_selected_updates(
        &self,
        _plan: &SelectedPackageUpdatePlan,
    ) -> Result<UpdateReadback, S2Error> {
        Err(unsupported_updates(&self.info().adapter_id))
    }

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

    /// Triggers or dry-run plans an asynchronous whole-machine software + firmware update (`system.update.install`).
    fn system_update_run(
        &self,
        _scope: UpdateScope,
        _auto_reboot: bool,
        _dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.install".into(),
            host: self.info().adapter_id,
            reason: "system update execution is not implemented by this host adapter".into(),
            siblings: Vec::new(),
        })
    }
}

/// Exchange a typed request with a fixed native helper. No target values
/// enter script source, argv or the environment.
pub fn update_probe<R: std::io::Read, T: serde::de::DeserializeOwned>(
    command: std::process::Command,
    pipe: impl Fn() -> std::io::Result<(R, std::process::Stdio)>,
    request: serde_json::Value,
) -> Result<T, S2Error> {
    use crate::finite::{Limits, capture_input};
    let live = request.get("execute").is_some();
    let limits = Limits {
        timeout: std::time::Duration::from_secs(if live { 3600 } else { 60 }),
        stdout: 32 * 1024 * 1024,
        stderr: 256 * 1024,
    };
    let out = capture_input(
        command,
        limits,
        pipe,
        || false,
        |_, _| {},
        Some(request.to_string().into_bytes()),
    )
    .map_err(|e| S2Error::Adapter(format!("Update helper failed: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(S2Error::Adapter(format!(
            "Update proof or installation failed: {}",
            stderr.trim().chars().take(1024).collect::<String>()
        )));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| S2Error::Adapter(format!("Incomplete native update evidence: {e}")))
}
