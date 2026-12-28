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
    let mut selected = Vec::new();
    if ids.is_empty() {
        selected.extend(rows.iter().filter(|s| s.installable));
    } else {
        for id in ids {
            let mut matches = rows.iter().filter(|s| s.id == *id);
            let row = match (matches.next(), matches.next()) {
                (Some(s), None) if s.installable => s,
                _ => {
                    return Err(S2Error::Parse {
                        message: format!(
                            "Suggestion `{id}` is missing, ambiguous or unavailable for installation."
                        ),
                        hint: format!(
                            "Refresh with `{INSPECT}` and select current installable IDs."
                        ),
                    });
                }
            };
            if !selected.contains(&row) {
                selected.push(row);
            }
        }
    }
    Ok(selected)
}

pub(super) fn install(
    adapter: &dyn PackagesAdapter,
    ids: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let rows = adapter.package_suggestions()?;
    let selected = select(&rows, ids)?;
    if selected.is_empty() {
        return Ok(NamespaceReceipt {
            namespace: ACTION.into(),
            verb: "run".into(),
            dry_run,
            outcome: "no_change".into(),
            backend: adapter.info().adapter_id,
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({"suggestion_ids": [], "packages": []})),
            message: "No optional packages are eligible for installation.".into(),
            native_action: None,
            inspect_cmd: Some(INSPECT.into()),
        });
    }
    let mut packages = Vec::new();
    for item in &selected {
        if !packages.contains(&item.name) {
            packages.push(item.name.clone());
        }
    }
    let mut receipt = adapter.package_action("install", &packages, dry_run)?;
    receipt.namespace = ACTION.into();
    receipt.inspect_cmd = Some(INSPECT.into());
    let mut current = receipt.current.take().unwrap_or_else(|| json!({}));
    current["suggestion_ids"] = json!(selected.iter().map(|s| &s.id).collect::<Vec<_>>());
    current["packages"] = json!(packages);
    if !dry_run && receipt.outcome == "applied" {
        match adapter.package_suggestions() {
            Ok(after) => {
                let remaining: Vec<_> = selected
                    .iter()
                    .filter(|s| after.iter().any(|item| item.id == s.id))
                    .map(|s| &s.id)
                    .collect();
                if !remaining.is_empty() {
                    receipt.outcome = "incomplete".into();
                    receipt.message.push_str(" Some helpers are still suggested. Check the service environment and refresh.");
                }
                current["remaining_ids"] = json!(remaining);
            }
            Err(error) => {
                receipt.outcome = "incomplete".into();
                receipt.message.push_str(&format!(
                    " Could not recheck suggestions after installation. {error}"
                ));
            }
        }
    }
    receipt.current = Some(current);
    Ok(receipt)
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
        for selection in ["", "preview-jpeg", "preview-jpeg preview-jpeg"] {
            let S2Response::NamespaceReceipt(r) = engine
                .execute_str(&format!(
                    "run package.suggestion.install {selection} --dry-run"
                ))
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
                    .execute_str(&format!("run package.suggestion.install {invalid}"))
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
        assert!(select(&rows, &[]).unwrap().is_empty());
        assert!(select(&rows, std::slice::from_ref(&id)).is_err());
        rows.push(FixtureAdapter.package_suggestions().unwrap().remove(0));
        assert!(select(&rows, &[id]).is_err());
    }
}
