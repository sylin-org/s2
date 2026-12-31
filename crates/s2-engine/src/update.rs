//! Packages owns progress, completion and the permission to request a reboot.
//! Providers resolve native steps once and report their accepted exits.
use crate::{UpdateJobHandle, UpdateJobManager};
use s2_spec::{NamespaceReceipt, UpdateScope};
use std::time::Instant;

/// A read-only advisory assessment cannot be passed to UpdatePlan::run.
/// Unknown coverage must never appear as a successful zero-candidate selection.
pub struct SecurityReview {
    pub backend: &'static str,
    pub coverage: &'static str,
    pub evidence: serde_json::Value,
    pub steps: &'static [&'static str],
}

impl SecurityReview {
    pub fn preview(self, started: Instant) -> NamespaceReceipt {
        NamespaceReceipt {
            namespace: "system.update.install".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: self.backend.into(),
            elevation_required: false,
            elapsed_ms: started.elapsed().as_millis() as u64,
            previous: None,
            current: Some(serde_json::json!({
                "scope": "security", "plan_kind": "advisory_review", "executable": false,
                "tracks": [], "commands": [], "auto_reboot": false, "dispatch_only": false,
                "security_candidate_count": null, "coverage": self.coverage,
                "evidence": self.evidence, "review_steps": self.steps,
            })),
            message: format!(
                "Review only. No verified security-only transaction is available. {}",
                self.steps.join(" ")
            ),
            native_action: None,
            inspect_cmd: Some("s2 get update".into()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UpdateProof {
    Completed,
    Dispatched,
}

pub struct UpdateStep<T> {
    pub track: &'static str,
    pub display: String,
    pub command: T,
    pub proof: UpdateProof,
}

pub struct UpdatePlan<T> {
    pub scope: UpdateScope,
    pub steps: Vec<UpdateStep<T>>,
    pub backend: String,
    pub elevation_required: bool,
    /// None when not requested or unavailable. Dispatch alone never permits reboot.
    pub reboot: Option<String>,
}

impl<T: Send + 'static> UpdatePlan<T> {
    fn dispatch_only(&self) -> bool {
        self.steps
            .iter()
            .any(|s| s.proof == UpdateProof::Dispatched)
    }

    pub fn native_action(&self) -> String {
        let mut actions: Vec<_> = self.steps.iter().map(|s| s.display.clone()).collect();
        if !self.dispatch_only()
            && let Some(action) = &self.reboot
        {
            actions.push(format!("if reboot_required: {action}"));
        }
        actions.join(" && ")
    }

    pub fn preview(&self, jobs: &UpdateJobManager) -> NamespaceReceipt {
        let action = self.native_action();
        let dispatch_only = self.dispatch_only();
        let mut tracks = Vec::new();
        for step in &self.steps {
            if !tracks.contains(&step.track) {
                tracks.push(step.track);
            }
        }
        let note = if dispatch_only {
            " Installation remains unverified and automatic reboot is disabled."
        } else {
            ""
        };
        NamespaceReceipt {
            namespace: "system.update.install".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: if self.steps.is_empty() {
                "unsupported_backend"
            } else {
                "planned_dry_run"
            }
            .into(),
            backend: self.backend.clone(),
            elevation_required: self.elevation_required,
            elapsed_ms: 0,
            previous: jobs.snapshot().map(|j| serde_json::json!(j)),
            current: Some(serde_json::json!({
                "scope": self.scope.as_str(),
                "tracks": tracks,
                "commands": self.steps.iter().map(|s| &s.display).collect::<Vec<_>>(),
                "auto_reboot": self.reboot.is_some() && !dispatch_only,
                "dispatch_only": dispatch_only,
            })),
            message: format!(
                "Dry-run plan for {} updates via {}.{}",
                self.scope.as_str(),
                action,
                note
            ),
            native_action: Some(action),
            inspect_cmd: Some("s2 watch update".into()),
        }
    }

    pub fn run(
        self,
        jobs: &UpdateJobManager,
        mut execute: impl FnMut(T, &UpdateJobHandle) -> Result<(), String> + Send + 'static,
        reboot_required: impl FnOnce() -> bool + Send + 'static,
        reboot: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> NamespaceReceipt {
        let started = Instant::now();
        let action = self.native_action();
        let dispatch_only = self.dispatch_only();
        let result = jobs.start_job(self.scope, "Starting update", move |handle| {
            let count = self.steps.len();
            if count == 0 {
                handle.finish_err("No update steps resolved");
                return;
            }
            for (index, step) in self.steps.into_iter().enumerate() {
                let pct = (10 + index * 80 / count) as u8;
                handle.set_phase("applying", &step.display, Some(pct));
                handle.push_log(format!("{} - {}", step.track, step.display));
                if let Err(reason) = execute(step.command, &handle) {
                    handle.finish_err(format!("{} failed ({reason})", step.display));
                    return;
                }
            }
            if dispatch_only {
                handle.finish_incomplete(
                    "Requests dispatched. Verify installation before rebooting.",
                );
                return;
            }
            let required = reboot_required();
            if required {
                handle.require_reboot();
            }
            if required && let Some(action) = self.reboot {
                if let Err(error) = reboot() {
                    handle.finish_err(format!(
                        "Updates completed but reboot request failed ({error})"
                    ));
                    return;
                }
                handle.push_log(format!("Reboot requested via {action}"));
            }
            handle.finish_ok(
                if required {
                    "Updates completed, reboot required"
                } else {
                    "Updates completed"
                },
                required,
            );
        });
        UpdateJobManager::enrollment_receipt(
            result,
            self.backend,
            self.elevation_required,
            action,
            started.elapsed().as_millis() as u64,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reboot_dispatch_failure_preserves_pending_reboot() {
        let jobs = UpdateJobManager::foreground();
        let plan = UpdatePlan {
            scope: UpdateScope::All,
            backend: "fixture".into(),
            elevation_required: true,
            reboot: Some("restart".into()),
            steps: vec![UpdateStep {
                track: "os",
                display: "install".into(),
                command: (),
                proof: UpdateProof::Completed,
            }],
        };
        let receipt = plan.run(
            &jobs,
            |_, _| Ok(()),
            || true,
            || Err("dispatch failed".into()),
        );
        assert_eq!(receipt.outcome, "failed");
        assert!(jobs.snapshot().unwrap().reboot_required);
    }

    #[test]
    fn ordered_tracks_gate_reboot_and_restart_has_no_implicit_replay() {
        use UpdateProof::*;
        for (proof, fail, outcome) in [
            (Completed, false, "applied_pending_reboot"),
            (Dispatched, false, "incomplete"),
            (Completed, true, "failed"),
            (Dispatched, true, "failed"),
        ] {
            let jobs = UpdateJobManager::foreground();
            let plan = UpdatePlan {
                scope: UpdateScope::All,
                backend: "fixture".into(),
                elevation_required: true,
                reboot: Some("restart".into()),
                steps: vec![
                    UpdateStep {
                        track: "os",
                        display: "first".into(),
                        command: 0,
                        proof,
                    },
                    UpdateStep {
                        track: "packages",
                        display: "second".into(),
                        command: 1,
                        proof: Completed,
                    },
                ],
            };
            let preview = plan.preview(&jobs);
            assert_eq!(preview.current.unwrap()["auto_reboot"], proof == Completed);
            let mut expected = 0;
            let receipt = plan.run(
                &jobs,
                move |i, h| {
                    assert_eq!(expected, i);
                    expected += 1;
                    h.push_log("é".repeat(2049));
                    if fail && i == 1 {
                        Err("exit 1".into())
                    } else {
                        Ok(())
                    }
                },
                move || {
                    assert!(!fail && proof == Completed);
                    true
                },
                move || {
                    assert!(!fail && proof == Completed);
                    Ok(())
                },
            );
            assert_eq!(receipt.native_action, preview.native_action);
            assert_eq!(receipt.outcome, outcome);
            let job = jobs.snapshot().unwrap();
            assert_eq!(
                job.log_tail.iter().any(|s| s.contains("Reboot requested")),
                outcome == "applied_pending_reboot"
            );
            assert!(job.log_tail.iter().all(|s| s.len() <= 2048));
            assert!(UpdateJobManager::new().snapshot().is_none());
        }
    }
}
