//! One service plan, no-op decision and proof rule for every native runtime.
use super::*;
use s2_spec::ServiceImpactPlan;
use std::time::{Duration, Instant};

/// What the native enable/disable actions actually change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ServiceStartupProof {
    StartMode,
    Autostart,
    Enabled,
}

pub struct ServiceOperation {
    pub backend: String,
    pub native_action: String,
    pub inspect_native: String,
    pub impact: ServiceImpactPlan,
    pub supported: bool,
    pub startup_proof: ServiceStartupProof,
}

/// Direct readback stays attached to the SCM handle. Unix managers are
/// re-read by key, since a successful command can precede convergence.
pub enum ServiceObservation {
    Poll,
    State(Option<ServiceStatus>),
    Startup(Option<ServiceStartMode>),
}
pub enum ServiceFailure {
    Dispatch(String),
    Timeout(String),
}
pub type ServiceDispatch = Result<ServiceObservation, ServiceFailure>;

fn state(service: &ServiceRecord, verb: ServiceVerb) -> ServiceObservation {
    match verb {
        ServiceVerb::enable | ServiceVerb::disable => {
            ServiceObservation::Startup(Some(service.start_mode))
        }
        _ => ServiceObservation::State(Some(service.status)),
    }
}

impl ServiceObservation {
    pub fn proof(&self, verb: ServiceVerb) -> (String, bool) {
        match self {
            Self::State(Some(status)) => (
                format!("{status:?}"),
                Some(*status) == verb.expected_post_status(),
            ),
            Self::Startup(Some(mode)) => (
                format!("{mode:?}"),
                match verb {
                    ServiceVerb::enable => matches!(
                        mode,
                        ServiceStartMode::auto | ServiceStartMode::delayed_auto
                    ),
                    ServiceVerb::disable => *mode == ServiceStartMode::disabled,
                    _ => false,
                },
            ),
            _ => ("unknown".into(), false),
        }
    }
}

impl ServiceStartupProof {
    fn observe(self, row: &ServiceRecord, verb: ServiceVerb) -> (String, bool) {
        if matches!(verb, ServiceVerb::enable | ServiceVerb::disable) {
            let expected = verb == ServiceVerb::enable;
            match self {
                Self::Enabled => {
                    let enabled = row.start_mode != ServiceStartMode::disabled;
                    return (
                        if enabled { "enabled" } else { "disabled" }.into(),
                        enabled == expected,
                    );
                }
                Self::Autostart => {
                    return (format!("{:?}", row.start_mode), row.autostart == expected);
                }
                Self::StartMode => {}
            }
        }
        state(row, verb).proof(verb)
    }
}

impl ServiceOperation {
    pub fn preview(self, svc: &ServiceRecord, verb: ServiceVerb) -> MutationReceipt {
        let (pre_status, _) = self.startup_proof.observe(svc, verb);
        let blast_radius = self.impact.primary_confirmed().to_vec();
        let suffix = self
            .impact
            .summary_clause()
            .map(|s| format!("; {s}"))
            .unwrap_or_default();
        let message = if self.supported {
            let privilege = if svc.elevation_required {
                "requires elevation"
            } else {
                "authorized"
            };
            format!(
                "Dry-run plan: would execute `{}` ({privilege}){suffix}",
                self.native_action
            )
        } else {
            format!("Unsupported service backend {}{suffix}", self.backend)
        };
        MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: true,
            outcome: if self.supported {
                ReceiptOutcome::planned_dry_run
            } else {
                ReceiptOutcome::unsupported_backend
            },
            converged: false,
            backend: self.backend,
            elevation_required: svc.elevation_required,
            pre_status: pre_status.clone(),
            post_status: pre_status,
            expected_status: if self.startup_proof == ServiceStartupProof::Enabled
                && verb == ServiceVerb::enable
            {
                "enabled".into()
            } else {
                verb.expected_post_state_label().into()
            },
            elapsed_ms: 0,
            blast_radius_count: blast_radius.len(),
            blast_radius,
            impact: Some(self.impact),
            horizontal_routes: Vec::new(),
            message,
            native_action: self.native_action,
            inspect_native: self.inspect_native,
        }
    }
}

pub fn invoke_service(
    adapter: &dyn RuntimeAdapter,
    id: &str,
    verb: ServiceVerb,
    dry: bool,
) -> Result<MutationReceipt, S2Error> {
    let inspect = |key: &str| {
        let mut rows = adapter.services(Some(key))?;
        match rows.len() {
            1 => Ok(rows.remove(0)),
            0 => Err(S2Error::NotFound {
                domain: "services".into(),
                id: key.into(),
            }),
            _ => Err(S2Error::Adapter("Ambiguous service identity".into())),
        }
    };
    let svc = inspect(id)?;
    let op = adapter.service_operation(&svc, verb)?;
    Ok(execute(
        &svc,
        verb,
        dry,
        op,
        || {
            let current = inspect(&svc.id).map_err(|e| ServiceFailure::Dispatch(e.to_string()))?;
            if current.id != svc.id
                || current.binary_path != svc.binary_path
                || current.elevation_required
            {
                return Err(ServiceFailure::Dispatch(
                    "Service identity or permission changed before dispatch".into(),
                ));
            }
            adapter.dispatch_service(&current, verb)
        },
        || {
            inspect(&svc.id)
                .ok()
                .filter(|v| v.id == svc.id && adapter.service_readback_matches(&svc, v, verb))
        },
        Duration::from_secs(3),
    ))
}

/// Dispatch exactly the observation and operation checked by selection
/// preflight. Native proof and convergence behavior match direct invocations.
pub(crate) fn dispatch_prepared(
    adapter: &dyn RuntimeAdapter,
    svc: &ServiceRecord,
    verb: ServiceVerb,
    op: ServiceOperation,
) -> MutationReceipt {
    execute(
        svc,
        verb,
        false,
        op,
        || adapter.dispatch_service(svc, verb),
        || {
            let mut rows = adapter.services(Some(&svc.id)).ok()?;
            if rows.len() != 1 {
                return None;
            }
            rows.pop()
                .filter(|v| v.id == svc.id && adapter.service_readback_matches(svc, v, verb))
        },
        Duration::from_secs(3),
    )
}

fn execute(
    svc: &ServiceRecord,
    verb: ServiceVerb,
    dry: bool,
    op: ServiceOperation,
    dispatch: impl FnOnce() -> ServiceDispatch,
    mut observe: impl FnMut() -> Option<ServiceRecord>,
    poll_budget: Duration,
) -> MutationReceipt {
    let proof = move |record: &ServiceRecord| op.startup_proof.observe(record, verb);
    let supported = op.supported;
    let mut result = op.preview(svc, verb);
    result.dry_run = dry;
    if dry || !supported {
        return result;
    }
    if verb != ServiceVerb::restart && proof(svc).1 {
        result.outcome = ReceiptOutcome::already_satisfied;
        result.converged = true;
        result.message = format!("{} already satisfies {}", svc.id, verb.as_str());
        return result;
    }
    if svc.elevation_required {
        result.outcome = ReceiptOutcome::elevation_required;
        result.message = format!("Changing {} requires elevation", svc.id);
        return result;
    }
    let start = Instant::now();
    result.post_status = "unknown".into();
    match dispatch() {
        Err(ServiceFailure::Dispatch(message)) => {
            result.outcome = ReceiptOutcome::failed;
            result.message = message;
        }
        Err(ServiceFailure::Timeout(message)) => {
            result.outcome = ReceiptOutcome::timeout_unconverged;
            result.message = message;
        }
        Ok(observation) => {
            let (label, reached) = match observation {
                ServiceObservation::Poll => {
                    let until = Instant::now() + poll_budget;
                    loop {
                        let proof =
                            observe().map_or_else(|| ("unknown".into(), false), |s| proof(&s));
                        let remaining = until.saturating_duration_since(Instant::now());
                        if proof.1 || remaining.is_zero() {
                            break proof;
                        }
                        std::thread::sleep(Duration::from_millis(150).min(remaining));
                    }
                }
                other => other.proof(verb),
            };
            result.post_status = label;
            result.converged = reached;
            result.outcome = if reached {
                ReceiptOutcome::converged
            } else {
                ReceiptOutcome::timeout_unconverged
            };
            result.message = format!(
                "{} {}: expected {}, observed {}",
                svc.id,
                verb.as_str(),
                result.expected_status,
                result.post_status
            );
        }
    }
    result.elapsed_ms = start.elapsed().as_millis() as u64;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn operation(backend: &str, svc: &ServiceRecord, verb: ServiceVerb) -> ServiceOperation {
        ServiceOperation {
            backend: backend.into(),
            native_action: "invoke".into(),
            inspect_native: "inspect".into(),
            impact: ServiceImpactPlan::unavailable(&svc.id, verb, "dependency access denied"),
            supported: true,
            startup_proof: if backend == "scm" {
                ServiceStartupProof::StartMode
            } else {
                ServiceStartupProof::Autostart
            },
        }
    }

    #[test]
    fn enabled_is_not_an_autostart_claim() {
        for verb in [ServiceVerb::enable, ServiceVerb::disable] {
            let mut row = FixtureAdapter.services(None).unwrap().remove(0);
            row.elevation_required = false;
            row.autostart = false;
            row.start_mode = if verb == ServiceVerb::enable {
                ServiceStartMode::disabled
            } else {
                ServiceStartMode::manual
            };
            let mut after = row.clone();
            after.start_mode = if verb == ServiceVerb::enable {
                ServiceStartMode::manual
            } else {
                ServiceStartMode::disabled
            };
            let plan = || ServiceOperation {
                startup_proof: ServiceStartupProof::Enabled,
                ..operation("runtime", &row, verb)
            };
            let receipt = execute(
                &row,
                verb,
                false,
                plan(),
                || Ok(ServiceObservation::Poll),
                || Some(after.clone()),
                Duration::ZERO,
            );
            assert!(receipt.converged);
            assert_eq!(receipt.expected_status, receipt.post_status);
            let repeat = execute(
                &after,
                verb,
                false,
                plan(),
                || panic!(),
                || panic!(),
                Duration::ZERO,
            );
            assert_eq!(repeat.outcome, ReceiptOutcome::already_satisfied);
            let stale = execute(
                &row,
                verb,
                false,
                plan(),
                || Ok(ServiceObservation::Poll),
                || Some(row.clone()),
                Duration::ZERO,
            );
            assert!(!stale.converged);
        }
    }

    #[test]
    fn lifecycle_conformance_across_native_readback_modes() {
        use ServiceVerb::*;
        for backend in ["scm", "linux", "rc.d"] {
            for verb in [start, stop, restart, enable, disable] {
                let mut before = FixtureAdapter.services(Some("Spooler")).unwrap().remove(0);
                before.elevation_required = false;
                before.status = if verb == start {
                    ServiceStatus::down
                } else {
                    ServiceStatus::up
                };
                before.autostart = verb == disable;
                before.start_mode = if before.autostart {
                    ServiceStartMode::auto
                } else {
                    ServiceStartMode::disabled
                };
                let mut after = before.clone();
                after.status = if verb == stop {
                    ServiceStatus::down
                } else {
                    ServiceStatus::up
                };
                after.autostart = verb == enable;
                after.start_mode = if after.autostart {
                    ServiceStartMode::auto
                } else {
                    ServiceStartMode::disabled
                };
                let no_dispatch = || panic!("unexpected native command");
                let no_poll = || panic!("unexpected re-read");
                let run = |svc: &ServiceRecord, dry| {
                    execute(
                        svc,
                        verb,
                        dry,
                        operation(backend, svc, verb),
                        no_dispatch,
                        no_poll,
                        Duration::ZERO,
                    )
                };
                let plan = run(&before, true);
                assert_eq!(plan.outcome, ReceiptOutcome::planned_dry_run);
                assert!(plan.message.contains("impact unknown"));
                let mut denied = before.clone();
                denied.elevation_required = true;
                assert_eq!(
                    run(&denied, false).outcome,
                    ReceiptOutcome::elevation_required
                );
                if verb != restart {
                    let mut already = after.clone();
                    already.elevation_required = true;
                    assert_eq!(
                        run(&already, false).outcome,
                        ReceiptOutcome::already_satisfied
                    );
                }
                let calls = Cell::new(0);
                let live = execute(
                    &before,
                    verb,
                    false,
                    operation(backend, &before, verb),
                    || {
                        calls.set(calls.get() + 1);
                        Ok(if backend == "scm" {
                            state(&after, verb)
                        } else {
                            ServiceObservation::Poll
                        })
                    },
                    || Some(after.clone()),
                    Duration::ZERO,
                );
                assert_eq!(calls.get(), 1);
                assert!(live.converged);
                assert_eq!(live.native_action, plan.native_action);
                assert_eq!(live.outcome, ReceiptOutcome::converged);
                for reply in [
                    Ok(ServiceObservation::Poll),
                    Err(ServiceFailure::Timeout("wait".into())),
                    Err(ServiceFailure::Dispatch("failed".into())),
                ] {
                    let failed = execute(
                        &before,
                        verb,
                        false,
                        operation(backend, &before, verb),
                        || reply,
                        || None,
                        Duration::ZERO,
                    );
                    assert!(!failed.converged);
                    assert_eq!(failed.post_status, "unknown");
                    assert!(crate::S2Response::Mutation(failed).action_failed());
                }
            }
        }
    }
}
