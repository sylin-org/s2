use super::*;

#[test]
fn loginctl_and_who_parsers_distinguish_session_uptime_and_headless_zero() {
    let now_ms = parse_systemd_timestamp_ms("Mon 2026-04-20 12:00:00 UTC").unwrap();

    let list_out = "\
  2 1000 sam   seat0 tty2
  5 1000 sam         pts/0
  9 1001 bob         pts/1
";
    let ids = parse_loginctl_list_sessions(list_out);
    assert_eq!(ids, vec!["2", "5", "9"]);

    let show_wayland = "\
Name=sam
Type=wayland
Seat=seat0
TTY=tty2
State=active
Timestamp=Mon 2026-04-20 10:00:00 UTC
LockedHint=no
Remote=no
";
    let show_ssh = "\
Name=sam
Type=tty
Seat=
TTY=pts/0
State=active
Timestamp=Mon 2026-04-20 11:30:00 UTC
LockedHint=no
Remote=yes
";
    let show_closing = "\
Name=bob
Type=tty
Seat=
TTY=pts/1
State=closing
Timestamp=Mon 2026-04-20 08:00:00 UTC
LockedHint=no
Remote=yes
";

    let s1 = parse_loginctl_show_session("2", show_wayland, now_ms).unwrap();
    let s2 = parse_loginctl_show_session("5", show_ssh, now_ms).unwrap();
    let s3 = parse_loginctl_show_session("9", show_closing, now_ms).unwrap();

    assert_eq!(s1.uptime_secs, 7_200);
    assert_eq!(s1.locked, Some(false));
    assert!(!s1.remote);
    assert_eq!(s2.uptime_secs, 1_800);
    assert!(s2.remote);

    let ov = build_session_overview(InitSystem::Systemd, vec![s2, s1, s3]);
    assert_eq!(ov.active_count, 2, "closing sessions must be excluded");
    assert_eq!(ov.primary_user.as_deref(), Some("sam"));
    assert_eq!(ov.uptime_secs, Some(7_200));
    assert_eq!(ov.locked, Some(false));
    assert!(ov.lock_supported);

    // Headless SSH-only systemd host: lock_supported must be false
    let ssh_only = build_session_overview(
        InitSystem::Systemd,
        vec![parse_loginctl_show_session("5", show_ssh, now_ms).unwrap()],
    );
    assert_eq!(ssh_only.active_count, 1);
    assert_eq!(ssh_only.uptime_secs, Some(1_800));
    assert!(!ssh_only.lock_supported);

    // Zero logged-in sessions: honest empty overview with uptime_secs = None
    let empty = build_session_overview(InitSystem::Systemd, Vec::new());
    assert_eq!(empty.active_count, 0);
    assert_eq!(empty.uptime_secs, None);
    assert_eq!(empty.primary_user, None);
    assert!(!empty.lock_supported);

    // Non-systemd `who -u` (GNU + BusyBox formats)
    let who_gnu = "\
alice    tty1         2026-04-20 11:00 00:12        1234
bob      pts/0        2026-04-20 11:45   .          5678 (192.168.1.50)
";
    let who_entries = parse_who_u(who_gnu, now_ms);
    assert_eq!(who_entries.len(), 2);
    assert_eq!(who_entries[0].user, "alice");
    assert_eq!(who_entries[0].uptime_secs, 3_600);
    assert!(!who_entries[0].remote);
    assert_eq!(who_entries[1].user, "bob");
    assert_eq!(who_entries[1].session_type, "ssh");
    assert!(who_entries[1].remote);
    assert_eq!(who_entries[1].uptime_secs, 900);

    let who_ov = build_session_overview(InitSystem::Runit, who_entries);
    assert_eq!(who_ov.active_count, 2);
    assert_eq!(who_ov.primary_user.as_deref(), Some("alice"));
    assert_eq!(who_ov.uptime_secs, Some(3_600));
    assert!(!who_ov.lock_supported);

    let who_busybox = "root     tty1         Apr 20 10:30\n";
    let bb = parse_who_u(who_busybox, now_ms);
    assert_eq!(bb.len(), 1);
    assert_eq!(bb[0].user, "root");
    assert_eq!(bb[0].uptime_secs, 5_400);
}

#[test]
fn session_lock_dry_run_and_headless_refusal_behave_honestly() {
    let now_ms = parse_systemd_timestamp_ms("Mon 2026-04-20 12:00:00 UTC").unwrap();
    let graphical = build_session_overview(
        InitSystem::Systemd,
        vec![SessionEntry {
            id: "42".into(),
            user: "sam".into(),
            session_type: "wayland".into(),
            seat: Some("seat0".into()),
            tty: Some("tty2".into()),
            state: "active".into(),
            uptime_secs: 600,
            started_at_ms: Some(now_ms - 600_000),
            locked: Some(false),
            remote: false,
        }],
    );
    let dry = execute_session_lock_with_overview(InitSystem::Systemd, &graphical, true)
        .expect("graphical systemd session dry-run lock");
    assert!(dry.dry_run);
    assert_eq!(dry.outcome, "planned_dry_run");
    assert_eq!(dry.namespace, "system.session.lock");
    assert_eq!(
        dry.native_action.as_deref(),
        Some("loginctl lock-session 42")
    );
    assert!(!dry.elevation_required);

    // Headless systemd host refuses honestly
    let headless = build_session_overview(InitSystem::Systemd, Vec::new());
    assert!(matches!(
        execute_session_lock_with_overview(InitSystem::Systemd, &headless, true),
        Err(S2Error::CapabilityUnavailable { .. })
    ));

    // Non-systemd hosts may provide elogind.
    let plan = execute_session_lock_with_overview(InitSystem::OpenRc, &graphical, true);
    assert_eq!(plan.is_ok(), crate::command::command_in_path("loginctl"));
}
