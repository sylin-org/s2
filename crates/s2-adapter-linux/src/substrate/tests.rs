use super::*;
use std::fs;

use crate::tests::unique_temp_dir;

#[test]
fn substrate_supervisor_detection_and_restart_dry_run_cover_all_inits() {
    let root = unique_temp_dir("substrate-sup");
    let missing = root.join("missing");
    let sd_unit = root.join("s2.service");
    let runit_svc = root.join("runit_s2");
    let openrc_init = root.join("openrc_s2");
    fs::write(&sd_unit, "[Unit]\nDescription=S2\n").unwrap();
    fs::create_dir_all(&runit_svc).unwrap();
    fs::write(&openrc_init, "#!/sbin/openrc-run\n").unwrap();

    assert_eq!(
        detect_substrate_supervisor_from(
            InitSystem::Systemd,
            &sd_unit,
            &missing,
            &missing,
            &missing
        ),
        ("systemd (s2.service)".into(), true)
    );
    assert_eq!(
        detect_substrate_supervisor_from(
            InitSystem::Runit,
            &missing,
            &missing,
            &runit_svc,
            &missing
        ),
        ("runit (s2)".into(), true)
    );
    assert_eq!(
        detect_substrate_supervisor_from(
            InitSystem::OpenRc,
            &missing,
            &missing,
            &missing,
            &openrc_init
        ),
        ("openrc (s2)".into(), true)
    );
    assert_eq!(
        detect_substrate_supervisor_from(
            InitSystem::Systemd,
            &missing,
            &missing,
            &missing,
            &missing
        ),
        ("foreground".into(), false)
    );

    // Dry-run receipts for each init
    let sd_dry = execute_substrate_restart_with_supervisor(
        InitSystem::Systemd,
        "systemd (s2.service)",
        true,
        false,
        true,
    )
    .unwrap();
    assert!(sd_dry.dry_run);
    assert_eq!(sd_dry.outcome, "planned_dry_run");
    assert_eq!(
        sd_dry.native_action.as_deref(),
        Some("systemctl restart s2.service")
    );

    let runit_dry = execute_substrate_restart_with_supervisor(
        InitSystem::Runit,
        "runit (s2)",
        true,
        false,
        true,
    )
    .unwrap();
    assert_eq!(runit_dry.native_action.as_deref(), Some("sv restart s2"));

    let openrc_dry = execute_substrate_restart_with_supervisor(
        InitSystem::OpenRc,
        "openrc (s2)",
        true,
        false,
        true,
    )
    .unwrap();
    assert_eq!(
        openrc_dry.native_action.as_deref(),
        Some("rc-service s2 restart")
    );

    // Foreground refuses honestly
    assert!(matches!(
        execute_substrate_restart_with_supervisor(
            InitSystem::Systemd,
            "foreground",
            false,
            true,
            true
        ),
        Err(S2Error::CapabilityUnavailable { .. })
    ));

    // Live restart without elevation fails upfront
    let err = execute_substrate_restart_with_supervisor(
        InitSystem::Systemd,
        "systemd (s2.service)",
        true,
        false,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, S2Error::Adapter(msg) if msg.contains("elevation required")));

    let _ = fs::remove_dir_all(&root);
}
