use super::*;
use crate::adapter::{UpdateTarget, unsupported_updates};
use s2_spec::{NamespaceReceipt, PackageRecord};
use std::{collections::BTreeSet, time::Instant};

fn identity(row: &PackageRecord) -> [&str; 4] {
    [&row.manager, &row.name, &row.arch, &row.origin]
}

fn target(row: &PackageRecord) -> Result<UpdateTarget, S2Error> {
    let candidate = row.available_version.as_deref().unwrap_or_default();
    if !row.update_available
        || candidate.trim().is_empty()
        || row.version.trim().is_empty()
        || row.version == candidate
    {
        return Err(error(format!(
            "Missing or invalid pending version for {}",
            row.name
        )));
    }
    Ok(UpdateTarget {
        manager: row.manager.clone(),
        name: row.name.clone(),
        arch: row.arch.clone(),
        origin: row.origin.clone(),
        installed_version: row.version.clone(),
        candidate_version: candidate.into(),
    })
}

impl Selection<'_> {
    pub(super) fn updates(&self, query: &WireQuery) -> Result<Receipt, S2Error> {
        let adapter = self.engine.adapter().as_ref();
        let authorize = || {
            self.check("system.package.upgrade", self.effect())?;
            self.authorize()
        };
        authorize()?;
        let snapshot = || self.select(query, || adapter.selected_update_inventory(), identity);
        let Snapshot { selected, rule, .. } = snapshot()?;
        // JSON tuples preserve empty dimensions and embedded delimiters.
        let keys = selected
            .iter()
            .map(|r| serde_json::json!(identity(r)).to_string())
            .collect::<Vec<_>>();
        let mut receipt = self.receipt(keys.iter().map(String::as_str));
        let Some(first) = selected.first() else {
            return Ok(finish(receipt));
        };
        let managers = selected
            .iter()
            .map(|r| r.manager.as_str())
            .collect::<BTreeSet<_>>();
        if managers.len() != 1 {
            return Err(error(format!("Conflicting package managers: {managers:?}")));
        }
        let manager = first.manager.as_str();
        if !adapter.pinned_update_managers().contains(&manager) {
            return Err(unsupported_updates(manager));
        }
        let targets = selected.iter().map(target).collect::<Result<Vec<_>, _>>()?;
        let start = Instant::now();
        authorize()?;
        let plan = adapter.plan_selected_updates(&targets)?;
        if plan.targets != targets
            || plan.proof.len() != targets.len()
            || plan.proof.iter().any(|s| s.trim().is_empty())
        {
            return Err(error("Incomplete or mismatched native candidate proof"));
        }
        let dry = self.mode == ActionMode::Plan;
        let mut current = serde_json::json!(&plan);
        let (outcome, message) = if dry {
            for item in &mut receipt.items {
                item.outcome = Status::Preview;
            }
            (
                "planned_dry_run",
                if plan.blocked.is_empty() {
                    "Exact version preview. No changes made.".to_string()
                } else {
                    format!("Blocked: {}", plan.blocked.join(", "))
                },
            )
        } else {
            if !plan.blocked.is_empty() {
                return Err(error(format!("Blocked: {}", plan.blocked.join(", "))));
            }
            authorize()?;
            let fresh = snapshot()?;
            if fresh.selected.len() != targets.len() {
                return Err(error("Candidate selection drift"));
            }
            for (row, expected) in fresh.selected.iter().zip(&targets) {
                if !rule.matches(row).map_err(error)? || target(row)? != *expected {
                    return Err(error(format!("Candidate drift for {}", expected.name)));
                }
            }
            authorize()?;
            let result = adapter.install_selected_updates(&plan)?;
            let complete = result.versions.len() == targets.len();
            for (i, (item, expected)) in receipt.items.iter_mut().zip(&targets).enumerate() {
                item.attempted = true;
                if complete && result.versions[i].as_ref() == Some(&expected.candidate_version) {
                    item.outcome = Status::Succeeded;
                } else {
                    item.outcome = Status::Failed;
                    item.message = format!(
                        "Could not verify {} at {}",
                        expected.name, expected.candidate_version
                    );
                }
            }
            current["readback"] = serde_json::json!(result);
            if receipt.items.iter().all(|i| i.outcome == Status::Succeeded) {
                (
                    if result.reboot_required == Some(true) {
                        "applied_pending_reboot"
                    } else {
                        "verified"
                    },
                    "Installed candidate versions verified.".into(),
                )
            } else {
                (
                    "incomplete",
                    "One or more installed versions could not be verified.".into(),
                )
            }
        };
        receipt.transaction_receipt = Some(NamespaceReceipt {
            namespace: self.binding.action.into(),
            verb: self.binding.verb.into(),
            dry_run: dry,
            outcome: outcome.into(),
            backend: manager.into(),
            elevation_required: !self.engine.adapter().info().elevation.is_privileged(),
            elapsed_ms: start.elapsed().as_millis() as u64,
            previous: None,
            current: Some(current),
            message,
            native_action: None,
            inspect_cmd: Some("s2 updates".into()),
        });
        Ok(finish(receipt))
    }
}
