#![forbid(unsafe_code)]

use linqr::verify::Proof;
use s2_engine::S2Engine;

#[test]
fn blockers_and_ready_are_disjoint() {
    assert!(matches!(
        S2Engine::placement_blocker().is_disjoint(&S2Engine::placement_ready()),
        Proof::Proven
    ));
    assert!(matches!(
        S2Engine::continuity_critical().is_disjoint(&S2Engine::continuity_stable()),
        Proof::Proven
    ));
}

#[test]
fn two_clean_sessions_witness_the_stability_boundary() {
    let stable = S2Engine::continuity_stable();
    let witness = stable.is_satisfiable().materialize().unwrap().unwrap();
    assert!(stable.matches(&witness).unwrap());
    assert!(!S2Engine::continuity_critical().matches(&witness).unwrap());
    assert_eq!(witness.checked, 2);
}

#[test]
fn stricter_tier_implies_baseline() {
    let strict = S2Engine::workload_tier(true, true);
    let baseline = S2Engine::workload_tier(true, false);
    assert!(matches!(strict.implies(&baseline), Proof::Proven));
    let witness = baseline
        .except(&strict)
        .is_satisfiable()
        .materialize()
        .unwrap()
        .unwrap();
    assert!(baseline.matches(&witness).unwrap());
    assert!(!strict.matches(&witness).unwrap());
}

#[test]
fn what_if_workload_diff_identifies_added_and_dropped_hosts() {
    let hosts = [
        S2Engine::candidate("both".into(), true, false),
        S2Engine::candidate("new".into(), false, false),
        S2Engine::candidate("old".into(), true, true),
        S2Engine::candidate("neither".into(), false, true),
    ];
    let (gained, lost) = S2Engine::what_if_workload_diff(
        &hosts,
        &S2Engine::workload_tier(true, false),
        &S2Engine::workload_tier(false, true),
    )
    .unwrap();
    assert_eq!(gained, ["new"]);
    assert_eq!(lost, ["old"]);
}

#[test]
fn workload_headroom_requires_installed_capacity_and_excludes_busy_devices() {
    use s2_spec::WorkloadCapacity;
    let installed = WorkloadCapacity::installed(8192);
    let ready = WorkloadCapacity::sufficient(8192);
    use linqr::prelude::*;
    let busy = WorkloadCapacity::rule(|c| c.total_mb >= 8192 && c.available_mb < 8192);
    assert!(matches!(ready.implies(&installed), Proof::Proven));
    assert!(matches!(ready.is_disjoint(&busy), Proof::Proven));
    assert!(matches!(
        WorkloadCapacity::sufficient(16384).implies(&ready),
        Proof::Proven
    ));
    assert!(matches!(
        installed.except(&ready).implies(&busy),
        Proof::Proven
    ));
    let witness = busy.is_satisfiable().materialize().unwrap().unwrap();
    assert!(witness.total_mb >= 8192 && witness.available_mb < 8192);
    assert!(
        ready
            .matches(&WorkloadCapacity {
                total_mb: 8192,
                available_mb: 8192
            })
            .unwrap()
    );
}
