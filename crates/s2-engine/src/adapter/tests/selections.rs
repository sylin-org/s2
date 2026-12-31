use super::*;
use crate::{Disposition, S2Engine};
use s2_spec::PackageSuggestion;

const INSTALL: &str = "suggestions where category=media do install";
fn suggestion(id: &str) -> PackageSuggestion {
    let mut row = FixtureAdapter.package_suggestions().unwrap().remove(0);
    row.id = id.into();
    row
}
fn installer(
    reads: Vec<Result<Vec<PackageSuggestion>, S2Error>>,
) -> (S2Engine, Arc<CoverageFixtureAdapter>) {
    let spy = Arc::new(CoverageFixtureAdapter {
        suggestions: std::sync::Mutex::new(reads.into()),
        ..Default::default()
    });
    (S2Engine::isolated(spy.clone()), spy)
}

#[test]
fn suggestions_have_one_envelope_and_at_most_one_transaction() {
    let mut shape = None;
    for count in [0, 1, 3] {
        let mut rows: Vec<_> = (0..count).map(|i| suggestion(&i.to_string())).collect();
        if count > 1 {
            rows[2].name = "second-package".into();
        }
        for dry in [true, false] {
            let (engine, spy) = installer(vec![Ok(rows.clone()), Ok(rows.clone()), Ok(vec![])]);
            let cmd = if dry {
                INSTALL.replace(" do ", " plan ")
            } else {
                INSTALL.into()
            };
            let response = engine.execute_str(&cmd).unwrap();
            let json = serde_json::to_value(&response).unwrap();
            assert_eq!(json["kind"], "selection_action_receipt");
            assert_eq!(
                serde_json::from_value::<S2Response>(json.clone()).unwrap(),
                response
            );
            let keys = json
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(shape.get_or_insert(keys.clone()), &keys);
            assert!(!response.action_failed());
            let S2Response::SelectionActionReceipt(r) = response else {
                panic!()
            };
            assert_eq!(r.matched_count, count);
            assert_eq!(r.items.len(), count);
            assert_eq!(r.transaction_receipt.is_some(), count > 0);
            assert_eq!(r.attempted_count, if dry { 0 } else { count });
            if count == 0 {
                assert_eq!(r.outcome, "no_change");
                assert!(spy.calls.lock().unwrap().is_empty());
            }
            assert_eq!(
                r.disposition,
                if dry && count > 0 {
                    Disposition::Preview
                } else {
                    Disposition::Complete
                }
            );
            let installs = spy.installs.lock().unwrap();
            assert_eq!(installs.len(), usize::from(!dry && count > 0));
            if !dry && count == 3 {
                assert_eq!(installs[0], ["libjpeg-turbo-progs", "second-package"]);
            }
        }
    }
}

#[test]
fn completeness_limit_is_inclusive() {
    let limit = s2_spec::catalog::SELECTION_COMPLETENESS_LIMIT;
    let rows = (0..limit).map(|i| suggestion(&i.to_string())).collect();
    let (engine, spy) = installer(vec![Ok(rows)]);
    let preview = engine
        .execute_str("suggestions where installable=true plan install")
        .unwrap();
    let S2Response::SelectionActionReceipt(receipt) = preview else {
        panic!()
    };
    assert_eq!(receipt.matched_count, limit);
    assert_eq!(receipt.disposition, Disposition::Preview);
    assert!(spy.installs.lock().unwrap().is_empty());
}

#[test]
fn unsafe_suggestions_never_reach_installer() {
    let a = suggestion("a");
    let b = suggestion("b");
    let mut manual = b.clone();
    manual.installable = false;
    let mut other = b.clone();
    other.manager = "other".into();
    let mut changed = a.clone();
    changed.name = "different".into();
    for (reads, expected) in [
        (vec![Ok(vec![a.clone(), manual])], "b (apt)"),
        (vec![Ok(vec![a.clone(), other])], "b (other)"),
        (vec![Ok(vec![a.clone(), a.clone()])], "AmbiguousIdentity"),
        (vec![Ok(vec![suggestion("")])], "AmbiguousIdentity"),
        (
            vec![Ok((0..=s2_spec::catalog::SELECTION_COMPLETENESS_LIMIT)
                .map(|i| suggestion(&i.to_string()))
                .collect())],
            "SnapshotCapacityExceeded",
        ),
        (
            vec![Err(S2Error::Adapter("incomplete provider".into()))],
            "incomplete",
        ),
        (vec![Ok(vec![a.clone()]), Ok(vec![changed])], "drift"),
        (vec![Ok(vec![a]), Ok(vec![])], "drift"),
    ] {
        let (engine, spy) = installer(reads);
        let e = engine.execute_str(INSTALL).unwrap_err();
        assert!(e.to_string().contains(expected), "{e}");
        assert!(spy.calls.lock().unwrap().is_empty());
    }
}

#[test]
fn suggestion_authorization_and_empty_ids_precede_acquisition() {
    for (name, verb) in [
        ("system.package.suggestion.inventory", PolicyVerb::Read),
        ("system.package.install", PolicyVerb::Run),
        ("system.package.suggestion.install", PolicyVerb::Run),
    ] {
        let (engine, spy) = installer(vec![]);
        let mut p = CapabilityPolicy::default();
        p.overrides
            .entry(name.into())
            .or_default()
            .set_verb(verb, Some(TrustRing::Off));
        engine.set_policy(p);
        assert!(
            matches!(engine.execute_str(INSTALL), Err(S2Error::PolicyDenied(_))),
            "{name}"
        );
        assert!(spy.calls.lock().unwrap().is_empty());
    }
    let (engine, spy) = installer(vec![]);
    for text in [
        "package.suggestion do install",
        "suggestions where binary_path=secret do install",
        "suggestions where account=secret plan install",
    ] {
        assert!(engine.execute_str(text).is_err(), "{text}");
    }
    assert!(spy.installs.lock().unwrap().is_empty());
}

#[test]
fn suggestion_readback_failure_is_not_success() {
    let row = vec![suggestion("a")];
    let (engine, spy) = installer(vec![Ok(row.clone()), Ok(row.clone()), Ok(row)]);
    let r = engine.execute_str(INSTALL).unwrap();
    assert!(r.action_failed());
    assert_eq!(spy.installs.lock().unwrap().len(), 1);
}

const START: &str = "service.inventory where status=down do start";

fn services(
    ids: &[&str],
    fault: Option<&'static str>,
) -> (Arc<S2Engine>, Arc<CoverageFixtureAdapter>) {
    let template = FixtureAdapter.services(Some("Spooler")).unwrap().remove(0);
    let rows = ids
        .iter()
        .map(|id| {
            let mut row = template.clone();
            row.id = (*id).into();
            row.start_mode = ServiceStartMode::disabled;
            row.elevation_required = false;
            if fault == Some("overlap") {
                row.status = ServiceStatus::up;
            }
            row
        })
        .collect();
    let spy = Arc::new(CoverageFixtureAdapter {
        service_rows: std::sync::Mutex::new(rows),
        fault,
        ..Default::default()
    });
    (Arc::new(S2Engine::isolated(spy.clone())), spy)
}

#[test]
fn native_service_keys_are_data_and_keep_individual_policy_checks() {
    for id in [
        "AMD Crash Defender Service",
        "file-system-/boot/efi",
        "name.with.dots",
        "literal[1]",
    ] {
        let (engine, spy) = services(&[id], None);
        let preview = engine
            .execute_str("service.inventory where status=down plan start")
            .unwrap();
        let S2Response::SelectionActionReceipt(receipt) = preview else {
            panic!()
        };
        assert_eq!(receipt.items[0].key, id);
        assert_eq!(receipt.items[0].steps[0].entity_id, id);
        assert_eq!(receipt.attempted_count, 0);
        let mut p = engine.policy();
        let key = if id.contains('.') {
            format!("system.service[{id}].start")
        } else {
            format!("system.service/{id}.start")
        };
        p.overrides
            .entry(key)
            .or_default()
            .set_verb(PolicyVerb::Run, Some(TrustRing::Off));
        engine.set_policy(p);
        assert!(matches!(
            engine.execute_str(START),
            Err(S2Error::PolicyDenied(_))
        ));
        assert!(spy.dispatches.lock().unwrap().is_empty());
        let (engine, spy) = services(&[id], None);
        assert!(!engine.execute_str(START).unwrap().action_failed());
        assert_eq!(*spy.dispatches.lock().unwrap(), [format!("{id} start")]);
    }
    let (engine, spy) = services(&["a", "bad\nname"], None);
    assert!(engine.execute_str(START).is_err());
    assert!(spy.dispatches.lock().unwrap().is_empty());
    let (engine, spy) = services(
        &["file-system-/boot/efi", "AMD Crash Defender Service", "koi"],
        None,
    );
    let err = engine
        .execute_str("service.inventory where status=down plan restart")
        .unwrap_err();
    assert!(err.to_string().contains("protected service koi"), "{err}");
    assert!(spy.dispatches.lock().unwrap().is_empty());
}

#[test]
fn service_preflight_prevents_all_effects() {
    for (id, verb) in [
        ("s2", "stop"),
        ("koi", "disable"),
        ("S2.service", "disable"),
        ("koi.service", "stop"),
    ] {
        let (engine, spy) = services(&["a", id, "c"], None);
        let err = engine
            .execute_str(&format!("service.inventory where status=down do {verb}"))
            .unwrap_err();
        assert!(err.to_string().contains("protected"), "{err}");
        assert!(spy.dispatches.lock().unwrap().is_empty());
    }
    let (engine, spy) = services(&["a", "b", "c"], None);
    let mut p = engine.policy();
    p.overrides
        .entry("system.service/b.enable".into())
        .or_default()
        .set_verb(PolicyVerb::Run, Some(TrustRing::Off));
    engine.set_policy(p);
    assert!(matches!(
        engine.execute_str(&format!("{START} and enable")),
        Err(S2Error::PolicyDenied(_))
    ));
    assert!(spy.dispatches.lock().unwrap().is_empty());
    let (engine, spy) = services(&["a", "b", "c"], Some("overlap"));
    let err = engine
        .execute_str("service.inventory where status=up do restart")
        .unwrap_err();
    assert!(err.to_string().contains("dependency conflict"), "{err}");
    assert!(spy.dispatches.lock().unwrap().is_empty());
}

#[test]
fn service_pipeline_visits_sorted_items_and_preserves_step_receipts() {
    let (engine, spy) = services(&["c", "b", "a"], None);
    let preview = engine
        .execute_str("service.inventory where status=down plan start and enable")
        .unwrap();
    assert_eq!(preview.disposition(), Disposition::Preview);
    let S2Response::SelectionActionReceipt(r) = preview else {
        panic!()
    };
    assert_eq!(r.attempted_count, 0);
    assert!(
        r.items
            .iter()
            .all(|i| i.steps.len() == 2 && i.steps.iter().all(|s| s.impact.is_some() && s.dry_run))
    );
    assert!(spy.dispatches.lock().unwrap().is_empty());
    let live = engine.execute_str(&format!("{START} and enable")).unwrap();
    assert!(!live.action_failed(), "{live:?}");
    assert_eq!(
        *spy.dispatches.lock().unwrap(),
        [
            "a start", "a enable", "b start", "b enable", "c start", "c enable"
        ]
    );
    let S2Response::SelectionActionReceipt(r) = live else {
        panic!()
    };
    assert_eq!((r.succeeded_count, r.attempted_count), (3, 3));
    assert!(
        engine
            .execute_str(START)
            .is_ok_and(|r| r.disposition() == Disposition::Complete)
    );
}

#[test]
fn service_failure_drift_and_revocation_preserve_partial_evidence_without_retry() {
    use s2_spec::SelectionItemOutcome::*;
    for (fault, expected) in [
        ("failure", Failed),
        ("identity", DriftDetected),
        ("predicate", DriftDetected),
        ("vanish", DriftDetected),
        ("revoke", PolicyChanged),
    ] {
        let (engine, spy) = services(&["c", "a", "b"], Some(fault));
        if fault == "revoke" {
            *spy.revoke.lock().unwrap() = Some(Arc::downgrade(&engine));
        }
        let r = engine.execute_str(START).unwrap();
        assert!(r.action_failed(), "{fault}");
        assert_eq!(r.disposition(), Disposition::Partial);
        let S2Response::SelectionActionReceipt(r) = r else {
            panic!()
        };
        assert_eq!(
            r.items.iter().map(|i| i.outcome).collect::<Vec<_>>(),
            [Succeeded, expected, Unattempted]
        );
        assert_eq!(
            (r.succeeded_count, r.failed_count, r.unattempted_count),
            (1, 1, 1)
        );
        assert_eq!(r.items[0].steps.len(), 1);
        assert_eq!(
            spy.dispatches.lock().unwrap().len(),
            if fault == "failure" { 2 } else { 1 }
        );
    }
    let (engine, spy) = services(&["b", "c"], Some("failure"));
    assert_eq!(
        engine.execute_str(START).unwrap().disposition(),
        Disposition::Failed
    );
    assert_eq!(spy.dispatches.lock().unwrap().len(), 1);
}

#[test]
fn veiled_service_filter_fails_before_inventory() {
    let (engine, spy) = services(&["a"], None);
    let scoped = engine.for_caller(TrustRing::Mesh, true);
    assert!(
        scoped
            .execute_str("service.inventory where binary_path=secret plan start")
            .is_err()
    );
    assert!(spy.calls.lock().unwrap().is_empty());
    assert!(spy.dispatches.lock().unwrap().is_empty());
}

#[cfg(feature = "fleet")]
#[test]
fn fleet_selection_previews_on_peers_and_respects_read_only() {
    let engine =
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider))
            .for_caller(TrustRing::Local, true);
    let text = "fleet/all service.inventory where id=s2d plan start";
    let S2Response::FleetResult {
        results, failures, ..
    } = engine.execute_str(text).unwrap()
    else {
        panic!()
    };
    assert!(failures.is_empty(), "{failures:?}");
    assert!(!results.is_empty());
    assert!(
        results
            .iter()
            .all(|r| r.response.disposition() == Disposition::Preview)
    );
    assert!(engine.execute_str(&text.replace(" plan ", " do ")).is_err());
}

#[test]
fn partial_suggestion_readback_preserves_verified_ids() {
    let mut second = suggestion("b");
    second.name = "other".into();
    let rows = vec![suggestion("a"), second.clone()];
    let (engine, spy) = installer(vec![Ok(rows.clone()), Ok(rows), Ok(vec![second])]);
    let reply = engine.execute_str(INSTALL).unwrap();
    assert!(reply.action_failed());
    assert_eq!(reply.disposition(), Disposition::Partial);
    let aggregate = S2Response::FleetResult {
        target: "all".into(),
        scope: Default::default(),
        queried_hosts: vec!["peer".into()],
        skipped_hosts: vec![],
        failures: vec![],
        results: vec![crate::FleetHostResponse {
            local_read: false,
            host: "peer".into(),
            response: reply.clone(),
        }],
        peer_outcomes: vec![],
        aggregation: None,
    };
    assert!(aggregate.action_failed());
    assert_eq!(aggregate.disposition(), Disposition::Partial);
    let S2Response::SelectionActionReceipt(r) = reply else {
        panic!()
    };
    assert_eq!((r.succeeded_count, r.failed_count), (1, 1));
    assert_eq!(spy.installs.lock().unwrap().len(), 1);
}

fn pending(manager: &str, arch: &str) -> PackageRecord {
    let mut row = FixtureAdapter
        .namespace_package_updates()
        .unwrap()
        .remove(0);
    row.manager = manager.into();
    row.arch = arch.into();
    row.origin.clear();
    row
}

fn updater(
    reads: Vec<Vec<PackageRecord>>,
    fault: Option<&'static str>,
) -> (S2Engine, Arc<CoverageFixtureAdapter>) {
    let spy = Arc::new(CoverageFixtureAdapter {
        updates: std::sync::Mutex::new(reads.into()),
        fault,
        ..Default::default()
    });
    (S2Engine::isolated(spy.clone()), spy)
}

#[test]
fn update_selection_is_ordered_pinned_and_read_back() {
    for manager in ["apt", "wua"] {
        let rows = vec![pending(manager, "x86"), pending(manager, "")];
        let (engine, spy) = updater(vec![rows.clone()], None);
        let S2Response::SelectionActionReceipt(r) =
            engine.execute_str("updates plan install").unwrap()
        else {
            panic!()
        };
        assert_eq!(r.disposition, Disposition::Preview);
        assert_eq!((r.matched_count, r.attempted_count), (2, 0));
        let details = r.transaction_receipt.unwrap().current.unwrap();
        assert_eq!(details["targets"][0]["arch"], "");
        assert_eq!(
            details["targets"][1]["candidate_version"],
            rows[0].available_version.clone().unwrap()
        );
        assert_eq!(details["dependencies"][0], "child@3");
        assert_eq!(*spy.calls.lock().unwrap(), ["inventory", "plan"]);
        for (fault, disposition) in [
            (None, Disposition::Complete),
            (Some("readback"), Disposition::Partial),
        ] {
            let (engine, spy) = updater(vec![rows.clone(), rows.clone()], fault);
            let reply = engine
                .execute_str("updates where security=true do install")
                .unwrap();
            assert_eq!(reply.disposition(), disposition);
            assert_eq!(reply.action_failed(), fault.is_some());
            assert_eq!(
                *spy.calls.lock().unwrap(),
                ["inventory", "plan", "inventory", "install"]
            );
        }
    }
}

#[test]
fn update_selection_refuses_drift_holds_or_broader_plans() {
    for manager in ["apt", "wua"] {
        let row = pending(manager, "amd64");
        for field in ["candidate", "predicate", "installed", "identity"] {
            let mut fresh = row.clone();
            match field {
                "candidate" => fresh.available_version = Some("different".into()),
                "installed" => fresh.version = "changed".into(),
                "predicate" => fresh.security = false,
                _ => fresh.origin = "elsewhere".into(),
            }
            let (engine, spy) = updater(vec![vec![row.clone()], vec![fresh]], None);
            let err = engine
                .execute_str("updates where security=true do install")
                .unwrap_err();
            assert!(err.to_string().contains("drift"), "{err}");
            assert_eq!(
                *spy.calls.lock().unwrap(),
                ["inventory", "plan", "inventory"]
            );
        }
        for reason in ["held", "widen"] {
            let (engine, spy) = updater(vec![vec![row.clone()]], Some(reason));
            assert!(engine.execute_str("updates do install").is_err());
            assert_eq!(*spy.calls.lock().unwrap(), ["inventory", "plan"]);
        }
    }
}

#[test]
fn update_selection_never_dispatches_ambiguous_incomplete_or_mixed_inputs() {
    let row = pending("apt", "amd64");
    let mut missing = row.clone();
    missing.available_version = None;
    let mut blank = row.clone();
    blank.available_version = Some(" ".into());
    let mut unnamed = row.clone();
    unnamed.name.clear();
    for (rows, message) in [
        (vec![row.clone(), row.clone()], "AmbiguousIdentity"),
        (vec![missing], "version"),
        (vec![blank], "version"),
        (vec![unnamed], "AmbiguousIdentity"),
        (vec![pending(" ", "")], "AmbiguousIdentity"),
        (vec![row.clone(), pending("wua", "")], "apt"),
    ] {
        let (engine, spy) = updater(vec![rows], None);
        let err = engine.execute_str("updates do install").unwrap_err();
        assert!(err.to_string().contains(message), "{err}");
        if message == "apt" {
            assert!(err.to_string().contains("wua"));
        }
        assert_eq!(*spy.calls.lock().unwrap(), ["inventory"]);
    }
    for rows in [vec![], vec![row]] {
        let (engine, spy) = updater(vec![rows], None);
        let S2Response::SelectionActionReceipt(r) = engine
            .execute_str("updates where name=absent do install")
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(r.matched_count, 0);
        assert_eq!(r.outcome, "no_change");
        assert_eq!(r.disposition, Disposition::Complete);
        assert_eq!(*spy.calls.lock().unwrap(), ["inventory"]);
    }
}

#[test]
fn unsupported_update_managers_never_reach_a_broad_upgrade() {
    for manager in [
        "apk",
        "xbps",
        "pacman",
        "rpm-ostree",
        "pkg",
        "nix",
        "guix",
        "winget",
        "flatpak",
    ] {
        for mode in ["plan", "do"] {
            let (engine, spy) = updater(vec![vec![pending(manager, "")]], None);
            let error = engine
                .execute_str(&format!("updates {mode} install"))
                .unwrap_err();
            assert!(
                matches!(error,S2Error::CapabilityUnavailable{reason,..} if reason.contains("unsupported_backend") && reason.contains(manager))
            );
            assert_eq!(*spy.calls.lock().unwrap(), ["inventory"]);
        }
    }
}

#[test]
fn all_update_grants_precede_inventory_even_for_preview() {
    for (mode, verb) in [("plan", PolicyVerb::Read), ("do", PolicyVerb::Run)] {
        for (resource, permission) in [
            ("system.package.updates", PolicyVerb::Read),
            ("system.package.updates.install", verb),
            ("system.package.upgrade", verb),
        ] {
            let (engine, spy) = updater(vec![], None);
            let mut p = engine.policy();
            p.overrides
                .entry(resource.into())
                .or_default()
                .set_verb(permission, Some(TrustRing::Off));
            engine.set_policy(p);
            assert!(
                matches!(
                    engine.execute_str(&format!("updates {mode} install")),
                    Err(S2Error::PolicyDenied(_))
                ),
                "{mode} {resource}"
            );
            assert!(spy.calls.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn dashboard_presets_are_read_only_executable_commands() {
    use crate::{FixtureFleetProvider, parse_command_str};
    const INDEX_HTML: &str = include_str!("../../../../s2-web/ui/index.html");
    let engine =
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider));
    let mut count = 0;
    for attr in ["data-cmd=\"", "data-windows-cmd=\""] {
        for tail in INDEX_HTML.split(attr).skip(1) {
            let cmd = tail.split('"').next().unwrap();
            let parsed = parse_command_str(cmd).unwrap_or_else(|err| panic!("{cmd}: {err}"));
            if !cfg!(feature = "fleet") && cmd.starts_with("fleet/") {
                assert!(parsed.plan().is_err(), "{cmd}");
                continue;
            }
            assert!(!parsed.plan().unwrap().mutates(), "{cmd}");
            // The general fixture deliberately lacks power policy and exact update proofs.
            let response = if cmd.starts_with("power.policy ") || cmd.starts_with("updates ") {
                let manager = if cmd.contains("manager=wua") {
                    "wua"
                } else {
                    "apt"
                };
                updater(vec![vec![pending(manager, "amd64")]], None)
                    .0
                    .execute_str(cmd)
            } else {
                engine.execute_str(cmd)
            }
            .unwrap_or_else(|err| panic!("{cmd}: {err}"));
            assert!(!response.action_failed(), "{cmd}: {response:?}");
            count += 1;
        }
    }
    assert!(count >= 20);
    let watch = INDEX_HTML
        .split_once("id=\"watch-domain\"")
        .unwrap()
        .1
        .split_once("</select>")
        .unwrap()
        .0;
    for option in watch.split("<option value=\"").skip(1) {
        let domain = option.split('"').next().unwrap();
        let cmd = format!("watch {domain} every 1s");
        parse_command_str(&cmd).unwrap_or_else(|err| panic!("{cmd}: {err}"));
    }
}

#[test]
fn dashboard_candidate_filter_pins_both_versions() {
    for (manager, arch, name, version, available) in [
        ("apt", "amd64", "tool", "1:2.0-1", "1:2.1-1"),
        (
            "wua",
            "",
            "00000000-0000-0000-0000-000000000001",
            "not_installed",
            "42",
        ),
    ] {
        let mut row = pending(manager, arch);
        row.origin = "security".into();
        row.name = name.into();
        row.version = version.into();
        row.available_version = Some(available.into());
        let mut changed = row.clone();
        changed.available_version = Some("999".into());
        let (engine, _) = updater(vec![vec![row], vec![changed]], None);
        let arch_filter = if arch.is_empty() {
            String::new()
        } else {
            format!(" and arch=\"{arch}\"")
        };
        let filter = format!(
            r#"updates where manager="{manager}" and name="{name}" and origin="security" and version="{version}" and available_version="{available}"{arch_filter}"#
        );
        for (mode, expected) in [("plan", 1), ("do", 0)] {
            let S2Response::SelectionActionReceipt(r) = engine
                .execute_str(&format!("{filter} {mode} install"))
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(r.matched_count, expected, "{manager} {mode}");
            assert_eq!(r.attempted_count, 0);
        }
    }
}
