//! Materialize a complete authorized selection before any native effects.
use crate::{
    ActionMode, ActionStep, Disposition, S2Engine, S2Error, SelectionActionReceipt as Receipt,
    SelectionItemReceipt as Item,
};
use linqr::prelude::{LinqSource, Queryable, Scalar};
use linqr_wire::{AllOrError, AuthorizedRule, Questions, WireQuery};
use s2_spec::{
    Catalog, PolicyVerb, ResourcePath, SelectionItemOutcome as Status,
    catalog::{ActionBinding, ExecutionStrategy, SELECTION_COMPLETENESS_LIMIT, TargetCardinality},
};
use std::collections::BTreeMap;
mod services;
mod updates;

struct Snapshot<T: Queryable> {
    rows: Vec<T>,
    selected: Vec<T>,
    rule: AuthorizedRule<T>,
}

struct Selection<'a> {
    engine: &'a S2Engine,
    revision: tokio::sync::watch::Receiver<()>,
    source: ResourcePath,
    binding: &'static ActionBinding,
    steps: &'a [ActionStep],
    mode: ActionMode,
}

fn error(e: impl std::fmt::Display) -> S2Error {
    S2Error::Adapter(format!("Selection refused: {e}"))
}

pub(super) fn index<T>(rows: &[T], id: impl Fn(&T) -> &str) -> Result<BTreeMap<&str, &T>, S2Error> {
    let mut by_id = BTreeMap::new();
    for row in rows {
        let key = id(row);
        if key.trim().is_empty() || key.contains('\0') || by_id.insert(key, row).is_some() {
            return Err(error(format!(
                "AmbiguousIdentity: missing or duplicate key {key:?}"
            )));
        }
    }
    Ok(by_id)
}

impl S2Engine {
    pub(super) fn execute_selection(
        &self,
        source: ResourcePath,
        query: &WireQuery,
        mode: ActionMode,
        steps: &[ActionStep],
    ) -> Result<Receipt, S2Error> {
        let binding = Catalog::binding(source.name(), TargetCardinality::Selection, &steps[0].verb)
            .ok_or_else(|| error("missing binding"))?;
        let selection = Selection {
            engine: self,
            revision: self.policy_revision(),
            source,
            binding,
            steps,
            mode,
        };
        selection.authorize()?;
        match (source.name(), binding.strategy) {
            ("system.package.suggestion.inventory", ExecutionStrategy::SingleTransaction) => {
                selection.suggestions(query)
            }
            ("system.service.inventory", ExecutionStrategy::PerItemSequential) => {
                selection.services(query)
            }
            ("system.package.updates", ExecutionStrategy::SingleTransaction) => {
                selection.updates(query)
            }
            _ => Err(error(
                "unsupported_backend: no selection executor for this binding",
            )),
        }
    }
}

impl Selection<'_> {
    fn check(&self, path: &str, verb: PolicyVerb) -> Result<(), S2Error> {
        self.engine.check_policy(
            path,
            verb,
            self.engine.caller_ring,
            self.engine.caller_read_only,
        )
    }
    fn effect(&self) -> PolicyVerb {
        if self.mode == ActionMode::Plan {
            PolicyVerb::Read
        } else {
            PolicyVerb::Run
        }
    }
    fn authorize(&self) -> Result<(), S2Error> {
        self.check(self.source.name(), PolicyVerb::Read)?;
        for step in self.steps {
            self.check(&step.action_path.canonical, self.effect())?;
        }
        if self.revision.has_changed().unwrap_or(true) {
            return Err(error("policy changed during selection"));
        }
        Ok(())
    }

    fn select<T: Queryable + Clone, const N: usize>(
        &self,
        query: &WireQuery,
        read: impl FnOnce() -> Result<Vec<T>, S2Error>,
        identity: impl Fn(&T) -> [&str; N],
    ) -> Result<Snapshot<T>, S2Error> {
        let permit = s2_spec::permits::permit_for_ring::<T>(
            self.source,
            self.engine.caller_ring,
            &self.engine.policy(),
        );
        let keyed = permit
            .answers(AllOrError {
                max_rows: SELECTION_COMPLETENESS_LIMIT,
            })
            .with_key_columns(self.binding.identity_columns)
            .compile(query)
            .map_err(error)?;
        // The published keyed selection keeps its rule private. Bind the same
        // caller and predicate for the final check against a fresh observation.
        let rule = permit.compile(query).map_err(error)?;
        self.authorize()?;
        let rows = read()?;
        let columns = self.binding.identity_columns;
        if columns.len() != N {
            return Err(error("AmbiguousIdentity: key arity differs from binding"));
        }
        let mut by_id = BTreeMap::new();
        for row in &rows {
            let key = identity(row);
            // Empty optional dimensions remain distinct tuple components.
            if key.iter().zip(columns).any(|(v, col)| {
                v.contains('\0')
                    || (v.trim().is_empty() && !(v.is_empty() && matches!(*col, "arch" | "origin")))
            }) || by_id.insert(key.map(str::to_owned), row).is_some()
            {
                return Err(error(format!(
                    "AmbiguousIdentity: invalid or duplicate key {key:?}"
                )));
            }
        }
        let keys = rows.as_slice().ask(&keyed).map_err(|e| match e {
            linqr_wire::WireExecError::Wire(linqr_wire::WireError::SnapshotCapacityExceeded {
                ..
            }) => error(format!(
                "SnapshotCapacityExceeded: more than {SELECTION_COMPLETENESS_LIMIT} matches"
            )),
            other => error(other),
        })?;
        let mut chosen = BTreeMap::new();
        for (key, _) in keys {
            let key = key
                .iter()
                .map(|value| match value {
                    Scalar::Str(k) => Ok(k.as_str().to_owned()),
                    _ => Err(error("AmbiguousIdentity: expected non-null string keys")),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let row = by_id
                .get(key.as_slice())
                .ok_or_else(|| error("missing selected identity"))?;
            if chosen.insert(key, (**row).clone()).is_some() {
                return Err(error("AmbiguousIdentity: repeated key"));
            }
        }
        self.authorize()?;
        let selected = chosen.into_values().collect();
        Ok(Snapshot {
            rows,
            selected,
            rule,
        })
    }

    fn receipt<'a>(&self, ids: impl Iterator<Item = &'a str>) -> Receipt {
        let items: Vec<_> = ids
            .map(|key| Item {
                key: key.into(),
                outcome: Status::Unattempted,
                attempted: false,
                steps: Vec::new(),
                message: String::new(),
            })
            .collect();
        Receipt {
            source: self.source.name().into(),
            verb: self
                .steps
                .iter()
                .map(|s| s.verb.as_str())
                .collect::<Vec<_>>()
                .join(" and "),
            action: self.binding.action.into(),
            mode: self.mode,
            strategy: self.binding.strategy,
            matched_count: items.len(),
            attempted_count: 0,
            succeeded_count: 0,
            failed_count: 0,
            skipped_count: 0,
            unattempted_count: items.len(),
            disposition: Disposition::Unknown,
            outcome: String::new(),
            items,
            transaction_receipt: None,
            summary: String::new(),
        }
    }

    fn suggestions(&self, query: &WireQuery) -> Result<Receipt, S2Error> {
        use crate::suggestions;
        let adapter = self.engine.adapter().as_ref();
        self.check("system.package.install", self.effect())?;
        let Snapshot { selected, rule, .. } =
            self.select(query, || adapter.package_suggestions(), |s| [s.id.as_str()])?;
        let mut receipt = self.receipt(selected.iter().map(|s| s.id.as_str()));
        if selected.is_empty() {
            return Ok(finish(receipt));
        }
        let selected = selected.iter().collect::<Vec<_>>();
        let packages = suggestions::packages(&selected)?;
        let dry = self.mode == ActionMode::Plan;
        if !dry {
            let fresh = adapter.package_suggestions()?;
            suggestions::revalidate(&selected, &fresh, |s| rule.matches(s).map_err(error))?;
        }
        self.check("system.package.install", self.effect())?;
        self.authorize()?;
        let result = suggestions::install_selected(adapter, &selected, &packages, dry);
        for item in &mut receipt.items {
            item.attempted = !dry;
            item.outcome = match &result {
                Ok(result) if !dry && result.verified.contains(&item.key) => Status::Succeeded,
                Ok(result)
                    if result.receipt.dry_run == dry
                        && !Disposition::namespace(&result.receipt).failed() =>
                {
                    if dry {
                        Status::Preview
                    } else {
                        Status::Succeeded
                    }
                }
                Ok(r) => {
                    item.message = r.receipt.message.clone();
                    Status::Failed
                }
                Err(e) => {
                    item.message = e.to_string();
                    Status::Failed
                }
            };
        }
        receipt.transaction_receipt = result.ok().map(|v| v.receipt);
        Ok(finish(receipt))
    }
}

fn finish(mut r: Receipt) -> Receipt {
    let count = |status| r.items.iter().filter(|i| i.outcome == status).count();
    r.attempted_count = r.items.iter().filter(|i| i.attempted).count();
    r.succeeded_count = count(Status::Succeeded);
    r.failed_count =
        count(Status::Failed) + count(Status::DriftDetected) + count(Status::PolicyChanged);
    r.skipped_count = count(Status::Skipped);
    r.unattempted_count = count(Status::Unattempted);
    r.disposition = disposition(&r);
    r.outcome = match r.disposition {
        Disposition::Complete if r.items.is_empty() => "no_change",
        Disposition::Complete => "complete",
        Disposition::Preview => "preview",
        Disposition::Partial => "partial",
        Disposition::Accepted => "accepted",
        Disposition::PendingReboot => "pending_reboot",
        _ => "failed",
    }
    .into();
    r.summary = format!(
        "{} matched, {} attempted, {} succeeded, {} failed, {} skipped, {} unattempted",
        r.matched_count,
        r.attempted_count,
        r.succeeded_count,
        r.failed_count,
        r.skipped_count,
        r.unattempted_count
    );
    r
}

// Never trust an incoming peer's disposition label over the item evidence.
pub(super) fn disposition(r: &Receipt) -> Disposition {
    if r.matched_count != r.items.len() {
        return Disposition::Failed;
    }
    if r.items.is_empty() {
        return Disposition::Complete;
    }
    let dry = r.mode == ActionMode::Plan;
    let successful = r
        .items
        .iter()
        .filter(|i| {
            i.outcome
                == if dry {
                    Status::Preview
                } else {
                    Status::Succeeded
                }
                && i.steps
                    .iter()
                    .all(|step| step.dry_run == dry && !Disposition::service(step).failed())
        })
        .count();
    if successful != r.items.len() || r.failed_count != 0 || r.unattempted_count != 0 {
        return if successful > 0 {
            Disposition::Partial
        } else {
            Disposition::Failed
        };
    }
    if r.strategy == ExecutionStrategy::SingleTransaction {
        return r
            .transaction_receipt
            .as_ref()
            .filter(|t| t.dry_run == dry)
            .map_or(Disposition::Failed, Disposition::namespace);
    }
    if dry {
        Disposition::Preview
    } else {
        Disposition::Complete
    }
}
