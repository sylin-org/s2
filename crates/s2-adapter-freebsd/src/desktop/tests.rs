use crate::capabilities::build_capabilities;
use crate::clock::{
    format_unix_utc, normalize_iso8601_offset, parse_localtime_symlink, parse_ntpq_pn,
    run_clock_sync,
};
use crate::console::TtyAppearanceState;
use crate::desktop::{namespace_get, namespace_set};
use crate::hostname::plan_freebsd_set_hostname;
use crate::probe::{CachedProbe, FreeBsdNamespaceProbe};
use s2_engine::S2Error;
use s2_spec::{NamespaceAccess, NamespacePath, NamespaceSensitivity};
use serde_json::json;
use std::sync::Mutex;
use std::time::Instant;

#[test]
fn honest_capability_catalog_omits_audio_when_sndstat_empty_and_omits_desktop_theme() {
    let no_audio = build_capabilities(&FreeBsdNamespaceProbe::headless_no_audio());
    assert!(
        !no_audio
            .iter()
            .any(|d| d.namespace.starts_with("system.audio")),
        "must omit system.audio.* when /dev/sndstat has 0 pcm devices"
    );
    assert!(no_audio.iter().any(|d| d.namespace == "system.clock"));
    assert!(
        no_audio
            .iter()
            .any(|d| d.namespace == "system.appearance.background.color")
    );
    assert!(
        !no_audio
            .iter()
            .any(|d| d.namespace == "system.appearance.theme")
    );
    assert!(
        no_audio
            .iter()
            .any(|d| d.namespace == "system.events" && d.backend == "freebsd/diff")
    );

    let with_audio = build_capabilities(&FreeBsdNamespaceProbe::with_oss_audio());
    assert!(
        with_audio
            .iter()
            .any(|d| { d.namespace == "system.audio.playback.volume" && d.backend == "freebsd/oss-mixer" })
    );
}

#[test]
fn clock_and_appearance_helpers_and_dry_run_receipts() {
    assert_eq!(format_unix_utc(1_797_886_912), "2026-12-21T21:01:52Z");
    assert_eq!(
        normalize_iso8601_offset("2026-12-21T16:01:52-0500"),
        "2026-12-21T16:01:52-05:00"
    );
    assert_eq!(
        parse_localtime_symlink("/usr/share/zoneinfo/America/New_York").as_deref(),
        Some("America/New_York")
    );

    let ntpq = "\
 remote           refid      st t when poll reach   delay   offset   jitter
==============================================================================
*203.0.113.10    .GPS.            1 u   42   64  377    8.123   -0.214   0.105
";
    let ntp = parse_ntpq_pn(ntpq);
    assert!(ntp.synced);
    assert_eq!(ntp.server, "203.0.113.10");

    let sync_receipt = run_clock_sync(&["pool.ntp.org".into()], true).unwrap();
    assert!(sync_receipt.dry_run);
    assert_eq!(sync_receipt.outcome, "planned_dry_run");
    assert_eq!(
        sync_receipt.native_action.as_deref(),
        Some("ntpdate pool.ntp.org")
    );

    let cache = Mutex::new(Some(CachedProbe {
        probe: FreeBsdNamespaceProbe::headless_no_audio(),
        pinned: true,
        captured_at: Instant::now(),
    }));
    let tty = Mutex::new(TtyAppearanceState::default());

    let bg_path = NamespacePath::parse("appearance.background.color").unwrap();
    let bg_receipt = namespace_set(
        &cache,
        &tty,
        "bsd-node-01",
        &bg_path,
        &["#112233".into()],
        true,
    )
    .unwrap();
    assert_eq!(bg_receipt.outcome, "planned_dry_run");
    assert_eq!(bg_receipt.current, Some(json!("#112233")));
    assert_eq!(bg_receipt.backend, "freebsd/tty-ansi");

    // Requesting desktop theme fails honestly with sibling TTY color hints.
    let theme_path = NamespacePath::parse("appearance.theme").unwrap();
    let err = namespace_get(&cache, &tty, "bsd-node-01", &theme_path).unwrap_err();
    match err {
        S2Error::CapabilityUnavailable { siblings, .. } => {
            assert!(
                siblings
                    .iter()
                    .any(|s| s == "system.appearance.background.color")
            );
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }
}

#[test]
fn system_name_capability_dry_run_planning_and_validation() {
    // 1. Advertised in capability catalog
    let caps = build_capabilities(&FreeBsdNamespaceProbe::headless_no_audio());
    let desc = caps
        .iter()
        .find(|d| d.namespace == "system.host.name")
        .expect("system.host.name capability descriptor");
    assert_eq!(desc.backend, "freebsd/hostname+sysrc");
    assert_eq!(desc.monikers, "hostname");
    assert_eq!(desc.access, NamespaceAccess::Rw);
    assert_eq!(desc.sensitivity, NamespaceSensitivity::Privileged);
    assert!(desc.elevation_required);

    // 2. Pure planner
    let planned = plan_freebsd_set_hostname("bsd-node-01", "bsd-node-02");
    assert_eq!(planned.namespace, "system.host.name");
    assert_eq!(planned.verb, "set");
    assert!(planned.dry_run);
    assert_eq!(planned.outcome, "planned_dry_run");
    assert_eq!(planned.backend, "freebsd/hostname+sysrc");
    assert!(planned.elevation_required);
    assert_eq!(planned.previous, Some(json!("bsd-node-01")));
    assert_eq!(planned.current, Some(json!("bsd-node-02")));
    assert_eq!(
        planned.native_action.as_deref(),
        Some("hostname bsd-node-02 && sysrc hostname=\"bsd-node-02\"")
    );
    assert_eq!(planned.inspect_cmd.as_deref(), Some("s2 get system.host.name"));
    assert!(planned.message.contains("mDNS"));

    // 3. Dry-run through `namespace_set` (zero subprocesses, both canonical and `hostname` moniker)
    let cache = Mutex::new(Some(CachedProbe {
        probe: FreeBsdNamespaceProbe::headless_no_audio(),
        pinned: true,
        captured_at: Instant::now(),
    }));
    let tty = Mutex::new(TtyAppearanceState::default());
    for raw_path in ["system.host.name", "hostname"] {
        let path = NamespacePath::parse(raw_path).unwrap();
        let rec = namespace_set(
            &cache,
            &tty,
            "bsd-node-01",
            &path,
            &["bsd-edge-09".into()],
            true,
        )
        .expect("dry-run set");
        assert_eq!(rec.outcome, "planned_dry_run");
        assert_eq!(
            rec.native_action.as_deref(),
            Some("hostname bsd-edge-09 && sysrc hostname=\"bsd-edge-09\"")
        );
    }

    // 4. RFC-1123 validation rejects invalid hostnames & multi-arg inputs
    let path = NamespacePath::parse("system.host.name").unwrap();
    for bad in ["bad;rm -rf /", "-bad", "bad-", "a.b", ""] {
        let err = namespace_set(&cache, &tty, "bsd-node-01", &path, &[bad.into()], true)
            .expect_err(&format!("expected `{bad}` to be rejected"));
        assert!(matches!(err, S2Error::Query { .. }));
    }
    let multi_err = namespace_set(
        &cache,
        &tty,
        "bsd-node-01",
        &path,
        &["bsd".into(), "node".into()],
        true,
    )
    .expect_err("multiple args must fail");
    assert!(matches!(multi_err, S2Error::Query { .. }));
}
