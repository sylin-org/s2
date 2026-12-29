//! Resolve opaque feature IDs on the target. Never take a package name or command from a caller.
use crate::{PackagesAdapter, S2Error};
use s2_spec::{NamespaceReceipt, PackageSuggestion};
use serde_json::json;

const ACTION: &str = "system.package.suggestion.install";
const INSPECT: &str = "s2 package.suggestion.inventory";

fn select<'a>(
    rows: &'a [PackageSuggestion],
    ids: &[String],
) -> Result<Vec<&'a PackageSuggestion>, S2Error> {
    if ids.is_empty() {
        return Err(S2Error::Parse {
            message: "Expected explicit suggestion IDs".into(),
            hint: format!("Select IDs from {INSPECT}."),
        });
    }
    let by_id = crate::select_exec::index(rows, |r| &r.id)?;
    let mut selected = Vec::new();
    for id in ids {
        let row = *by_id
            .get(id.as_str())
            .ok_or_else(|| S2Error::Adapter(format!("Missing suggestion {id}")))?;
        if !selected.contains(&row) {
            selected.push(row);
        }
    }
    packages(&selected)?;
    Ok(selected)
}

pub(super) fn packages(selected: &[&PackageSuggestion]) -> Result<Vec<String>, S2Error> {
    let Some(first) = selected.first() else {
        return Err(S2Error::Adapter("Empty suggestion transaction".into()));
    };
    let incompatible = selected
        .iter()
        .any(|s| s.manager.trim().is_empty() || s.manager != first.manager);
    let blocked = selected
        .iter()
        .filter(|s| incompatible || !s.installable || s.name.trim().is_empty())
        .map(|s| format!("{} ({})", s.id, s.manager))
        .collect::<Vec<_>>();
    if !blocked.is_empty() {
        return Err(S2Error::Adapter(format!(
            "Ineligible or incompatible suggestions: {}",
            blocked.join(", ")
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    Ok(selected
        .iter()
        .filter(|s| seen.insert(&s.name))
        .map(|s| s.name.clone())
        .collect())
}

pub(super) fn revalidate(
    selected: &[&PackageSuggestion],
    fresh: &[PackageSuggestion],
    matches: impl Fn(&PackageSuggestion) -> Result<bool, S2Error>,
) -> Result<(), S2Error> {
    let index = crate::select_exec::index(fresh, |s| &s.id)?;
    for old in selected {
        if let Some(row) = index.get(old.id.as_str())
            && row.installable
            && old.manager == row.manager
            && old.name == row.name
            && matches(row)?
        {
            continue;
        }
        return Err(S2Error::Adapter(format!(
            "Suggestion mapping drift for {}",
            old.id
        )));
    }
    Ok(())
}

pub(super) fn install(
    adapter: &dyn PackagesAdapter,
    ids: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let rows = adapter.package_suggestions()?;
    let selected = select(&rows, ids)?;
    let packages = packages(&selected)?;
    if !dry_run {
        revalidate(&selected, &adapter.package_suggestions()?, |_| Ok(true))?;
    }
    install_selected(adapter, &selected, &packages, dry_run).map(|result| result.receipt)
}

pub(super) struct Installation {
    pub receipt: NamespaceReceipt,
    pub verified: std::collections::BTreeSet<String>,
}

pub(super) fn install_selected(
    adapter: &dyn PackagesAdapter,
    selected: &[&PackageSuggestion],
    packages: &[String],
    dry_run: bool,
) -> Result<Installation, S2Error> {
    let mut receipt = adapter.package_action("install", packages, dry_run)?;
    receipt.verb = "install".into();
    receipt.namespace = ACTION.into();
    receipt.inspect_cmd = Some(INSPECT.into());
    let mut current = receipt.current.take().unwrap_or_else(|| json!({}));
    current["suggestion_ids"] = json!(selected.iter().map(|s| &s.id).collect::<Vec<_>>());
    current["packages"] = json!(packages);
    let mut verified = std::collections::BTreeSet::new();
    if !dry_run {
        let complete = s2_spec::Disposition::namespace(&receipt) == s2_spec::Disposition::Complete;
        let after = adapter.package_suggestions().and_then(|rows| {
            crate::select_exec::index(&rows, |s| &s.id)?;
            Ok(rows
                .into_iter()
                .map(|s| s.id)
                .collect::<std::collections::BTreeSet<_>>())
        });
        match after {
            Ok(ids) => {
                let mut remaining = Vec::new();
                for row in selected {
                    if ids.contains(&row.id) {
                        remaining.push(&row.id);
                    } else if complete {
                        verified.insert(row.id.clone());
                    }
                }
                if complete && !remaining.is_empty() {
                    receipt.outcome = "incomplete".into();
                    receipt.message.push_str(" Some helpers are still suggested. Check the service environment and refresh.");
                }
                current["remaining_ids"] = json!(remaining);
            }
            Err(error) => {
                if complete {
                    receipt.outcome = "incomplete".into();
                }
                receipt.message.push_str(&format!(
                    " Could not recheck suggestions after installation. {error}"
                ));
            }
        }
    }
    receipt.current = Some(current);
    Ok(Installation { receipt, verified })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, S2Engine, S2Response};

    #[test]
    fn typed_filter_and_install_plan_use_live_ids() {
        let engine = S2Engine::isolated(std::sync::Arc::new(FixtureAdapter));
        let S2Response::QueryResult { rows, .. } = engine
            .execute_str("package.suggestion.inventory where benefit=accelerate select id,name")
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(rows[0]["id"], "preview-jpeg");
        assert_eq!(rows[0]["name"], "libjpeg-turbo-progs");
        assert!(
            engine
                .execute_str("package.suggestion plan install")
                .is_err()
        );
        for selection in ["preview-jpeg", "preview-jpeg preview-jpeg"] {
            let S2Response::NamespaceReceipt(r) = engine
                .execute_str(&format!("package.suggestion plan install {selection}"))
                .unwrap()
            else {
                panic!()
            };
            assert!(r.dry_run);
            assert_eq!(r.namespace, ACTION);
            assert_eq!(
                r.native_action.as_deref(),
                Some("apt-get -y install libjpeg-turbo-progs")
            );
            assert_eq!(
                r.current.unwrap()["suggestion_ids"],
                json!(["preview-jpeg"])
            );
        }
        for invalid in [
            "preview-jpeg obsolete",
            "libjpeg-turbo-progs",
            "--all",
            "unknown",
        ] {
            assert!(
                engine
                    .execute_str(&format!("package.suggestion do install {invalid}"))
                    .is_err()
            );
        }
    }

    #[cfg(feature = "fleet")]
    #[test]
    fn fleet_filters_suggestions_on_each_host() {
        let engine = S2Engine::isolated_with_fleet(
            std::sync::Arc::new(FixtureAdapter),
            std::sync::Arc::new(crate::FixtureFleetProvider),
        );
        let S2Response::FleetResult {
            results, failures, ..
        } = engine
            .execute_str("fleet/all package.suggestion.inventory where category=media")
            .unwrap()
        else {
            panic!()
        };
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!results.is_empty());
    }

    #[test]
    fn reject_manual_items_and_ambiguous_selections() {
        let mut rows = FixtureAdapter.package_suggestions().unwrap();
        let id = rows[0].id.clone();
        rows[0].installable = false;
        assert!(select(&rows, &[]).is_err());
        assert!(select(&rows, std::slice::from_ref(&id)).is_err());
        rows.push(FixtureAdapter.package_suggestions().unwrap().remove(0));
        assert!(select(&rows, &[id]).is_err());
    }
}
