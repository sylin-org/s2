use super::*;
use std::fs;

use crate::tests::unique_temp_dir;

#[test]
fn substrate_supervisor_detection_and_restart_dry_run_cover_all_inits() {
    let root = unique_temp_dir("substrate-sup");
    let machine = Some(Scope::Machine);
    let user = Some(Scope::User);
    let user_file = root.join(reg::USER_UNIT);
    let has_both = |path: &Path| path == user_file || path == Path::new(reg::SYSTEM_UNIT);
    assert_eq!(
        resolve(InitSystem::Systemd, None, Some(&root), has_both),
        None
    );
    assert_eq!(
        resolve(InitSystem::Systemd, user, Some(&root), |p| p
            == Path::new(reg::SYSTEM_UNIT)),
        None
    );
    let systemd = resolve(InitSystem::Systemd, machine, Some(&root), has_both);
    let systemd_user = resolve(InitSystem::Systemd, user, Some(&root), has_both);
    assert_eq!(systemd, Some(Registration::Systemd(Scope::Machine)));
    assert_eq!(systemd_user, Some(Registration::Systemd(Scope::User)));
    let runit = resolve(InitSystem::Runit, machine, None, |p| {
        p == Path::new(reg::RUNIT)
    });
    let openrc = resolve(InitSystem::OpenRc, machine, None, |p| {
        p == Path::new(reg::OPENRC)
    });
    let user_plan =
        execute_substrate_restart_with_supervisor(InitSystem::Systemd, systemd_user, false, true)
            .unwrap();
    assert!(!user_plan.elevation_required);
    assert_eq!(
        user_plan.native_action.as_deref(),
        Some("systemctl --user restart s2.service")
    );

    // Dry-run receipts for each init
    let sd_dry =
        execute_substrate_restart_with_supervisor(InitSystem::Systemd, systemd, false, true)
            .unwrap();
    assert!(sd_dry.dry_run);
    assert_eq!(sd_dry.outcome, "planned_dry_run");
    assert_eq!(
        sd_dry.native_action.as_deref(),
        Some("systemctl restart s2.service")
    );

    let runit_dry =
        execute_substrate_restart_with_supervisor(InitSystem::Runit, runit, false, true).unwrap();
    assert_eq!(runit_dry.native_action.as_deref(), Some("sv restart s2"));

    let openrc_dry =
        execute_substrate_restart_with_supervisor(InitSystem::OpenRc, openrc, false, true).unwrap();
    assert_eq!(
        openrc_dry.native_action.as_deref(),
        Some("rc-service s2 restart")
    );

    // Foreground refuses honestly
    assert!(matches!(
        execute_substrate_restart_with_supervisor(InitSystem::Systemd, None, true, true),
        Err(S2Error::CapabilityUnavailable { .. })
    ));

    // Live restart without elevation fails upfront
    let err = execute_substrate_restart_with_supervisor(InitSystem::Systemd, systemd, false, false)
        .unwrap_err();
    assert!(matches!(err, S2Error::Adapter(msg) if msg.contains("elevation required")));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shepherd_requires_machine_scope_and_proven_daemon_ownership() {
    let marker = b"HOME=/root\0S2_STARTUP_SCOPE=machine\0";
    let machine = Some(Scope::Machine);
    let owner = shepherd_owner(machine, false, 42, 42, marker);
    assert_eq!(owner, Some(Registration::Shepherd(42)));
    assert_eq!(shepherd_owner(None, true, 42, 21, marker), owner);
    assert_eq!(
        shepherd_owner(Some(Scope::User), true, 42, 21, marker),
        None
    );
    assert_eq!(shepherd_owner(None, false, 42, 21, marker), None);
    assert_eq!(shepherd_owner(machine, false, 42, 21, marker), None);
    assert_eq!(
        shepherd_owner(None, true, 42, 21, b"OTHER_S2_STARTUP_SCOPE=machine\0"),
        None
    );
    let dry =
        execute_substrate_restart_with_supervisor(InitSystem::Shepherd, owner, true, true).unwrap();
    let (expected, _, _) = crate::services::native_service_commands(
        InitSystem::Shepherd,
        "s2",
        s2_spec::ServiceVerb::restart,
    );
    assert_eq!(dry.native_action, Some(expected));
    assert!(dry.elevation_required);
    assert!(
        execute_substrate_restart_with_supervisor(InitSystem::Shepherd, owner, false, false)
            .is_err()
    );
}
