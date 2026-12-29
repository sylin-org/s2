use super::*;
use crate::adapter::{ServiceOperation, dispatch_prepared};
use s2_spec::{NamespacePath, ServiceRecord, ServiceVerb, plan_service_impact};
use std::collections::BTreeSet;

struct Prepared {
    path: String,
    verb: ServiceVerb,
    operation: ServiceOperation,
}

fn protected(id: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    let name = id.strip_suffix(".service").unwrap_or(&id);
    matches!(
        name,
        "s2" | "s2d" | "s2-daemon" | "koi" | "koid" | "koi-mesh" | "s\u{b2}"
    )
}

impl Selection<'_> {
    fn bound_service(&self, step: &ActionStep, id: &str) -> Result<(String, ServiceVerb), S2Error> {
        let collection = step
            .action_path
            .collection
            .as_deref()
            .ok_or_else(|| error("missing service collection"))?;
        let binding = Catalog::binding(collection, TargetCardinality::KeyedItem, &step.verb)
            .ok_or_else(|| error("missing keyed service action"))?;
        // The parser already validated the catalog action. A selected native
        // identity is data (including SCM spaces and Shepherd mount paths),
        // never command text. Check both the catalog and per-item ceilings.
        if binding.action != step.action_path.canonical
            || step.action_path.item_key.as_deref() != Some("k")
            || step.action_path.member.as_deref() != Some(step.verb.as_str())
        {
            return Err(error("ambiguous service binding"));
        }
        if id.chars().any(char::is_control) {
            return Err(error("invalid service identity"));
        }
        let path = NamespacePath::item_policy_key(collection, id, Some(&step.verb));
        self.check(&path, self.effect())?;
        let verb = ServiceVerb::parse(&step.verb).ok_or_else(|| error("invalid service verb"))?;
        Ok((path, verb))
    }

    pub(super) fn services(&self, query: &WireQuery) -> Result<Receipt, S2Error> {
        let adapter = self.engine.adapter().as_ref();
        let Snapshot {
            rows,
            selected,
            rule,
        } = self.select(query, || adapter.services(None), |s| [s.id.as_str()])?;
        let mut receipt = self.receipt(selected.iter().map(|s| s.id.as_str()));
        if selected.is_empty() {
            return Ok(finish(receipt));
        }
        let dry = self.mode == ActionMode::Plan;
        let keys: BTreeSet<_> = selected.iter().map(|s| s.id.to_ascii_lowercase()).collect();
        let mut targets = Vec::with_capacity(selected.len());
        let mut disruptive = false;
        for svc in &selected {
            let mut commands = Vec::new();
            for step in self.steps {
                let (path, verb) = self.bound_service(step, &svc.id)?;
                if matches!(
                    verb,
                    ServiceVerb::stop | ServiceVerb::disable | ServiceVerb::restart
                ) {
                    if protected(&svc.id) {
                        return Err(error(format!("protected service {}", svc.id)));
                    }
                    disruptive = true;
                }
                if !dry && svc.elevation_required {
                    return Err(error(format!("{} requires elevation", svc.id)));
                }
                commands.push((path, verb));
            }
            targets.push(commands);
        }
        let deps = if disruptive {
            adapter.service_dependencies()?
        } else {
            Vec::new()
        };
        let mut plans = Vec::with_capacity(selected.len());
        for (svc, commands) in selected.iter().zip(targets) {
            let mut planned = Vec::new();
            for (path, verb) in commands {
                let impact = plan_service_impact(&svc.id, verb, &rows, Ok(&deps));
                if let Some(other) = impact
                    .primary_confirmed()
                    .iter()
                    .chain(impact.primary_potential())
                    .find(|id| keys.contains(&id.to_ascii_lowercase()) || protected(id))
                {
                    return Err(error(format!(
                        "dependency conflict between {} and {other}",
                        svc.id
                    )));
                }
                let operation = adapter.service_operation_with_impact(svc, verb, impact)?;
                if !operation.supported {
                    return Err(error(format!("unsupported_backend for {path}")));
                }
                planned.push(Prepared {
                    path,
                    verb,
                    operation,
                });
            }
            plans.push(planned);
        }
        self.authorize()?;
        for ((svc, plan), item) in selected.iter().zip(plans).zip(&mut receipt.items) {
            if dry {
                item.steps = plan
                    .into_iter()
                    .map(|p| p.operation.preview(svc, p.verb))
                    .collect();
                item.outcome = Status::Preview;
            } else if let Err((status, message)) = self.run_item(svc, plan, &rule, item) {
                item.outcome = status;
                item.message = message;
                break;
            } else {
                item.outcome = Status::Succeeded;
            }
        }
        Ok(finish(receipt))
    }

    fn run_item(
        &self,
        svc: &ServiceRecord,
        plan: Vec<Prepared>,
        rule: &AuthorizedRule<ServiceRecord>,
        item: &mut Item,
    ) -> Result<(), (Status, String)> {
        let adapter = self.engine.adapter().as_ref();
        for (i, p) in plan.into_iter().enumerate() {
            let authorize = || {
                self.authorize()
                    .and_then(|()| self.check(&p.path, PolicyVerb::Run))
                    .map_err(|e| (Status::PolicyChanged, e.to_string()))
            };
            authorize()?;
            let rows = adapter
                .services(Some(&svc.id))
                .map_err(|e| (Status::Failed, e.to_string()))?;
            let drift = || {
                (
                    Status::DriftDetected,
                    format!("Service identity or selection changed for {}", svc.id),
                )
            };
            let [fresh] = rows.as_slice() else {
                return Err(drift());
            };
            // Membership is checked at the item boundary. A prior step on this
            // same service can intentionally change the predicate (start + enable).
            if fresh.id != svc.id
                || fresh.binary_path != svc.binary_path
                || fresh.elevation_required
                || (i == 0
                    && !rule
                        .matches(fresh)
                        .map_err(|e| (Status::Failed, e.to_string()))?)
            {
                return Err(drift());
            }
            authorize()?;
            item.attempted = true;
            let step = dispatch_prepared(adapter, fresh, p.verb, p.operation);
            let failed = Disposition::service(&step).failed();
            item.steps.push(step);
            if failed {
                return Err((Status::Failed, format!("{} failed", p.path)));
            }
        }
        Ok(())
    }
}
