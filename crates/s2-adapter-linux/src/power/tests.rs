use super::*;

use crate::tests::unique_temp_dir;

#[test]
fn reboot_required_parsers_handle_debian_ostree_and_kernel_mismatch() {
    // Debian/Ubuntu reboot-required + pkgs
    let r1 = parse_reboot_required_files(
        Some("*** System restart required ***\n"),
        Some("linux-image-6.8.0-45-generic\nlibc6\nlinux-image-6.8.0-45-generic\n"),
    )
    .expect("should report reboot required with packages");
    assert!(r1.contains("linux-image-6.8.0-45-generic"));
    assert!(r1.contains("libc6"));

    let r2 = parse_reboot_required_files(Some("*** System restart required ***\n"), None)
        .expect("marker without pkgs");
    assert_eq!(r2, "System restart required");
    assert!(parse_reboot_required_files(None, Some("libc6\n")).is_none());

    // Kernel module mismatch
    assert!(
        detect_kernel_module_mismatch(
            "6.12.5-arch1-1",
            &["6.12.5-arch1-1".into(), "6.12.4-arch1-1".into()]
        )
        .is_none()
    );
    let k_mismatch = detect_kernel_module_mismatch("6.12.5-arch1-1\n", &["6.12.8-arch1-1".into()])
        .expect("missing running kernel modules should trigger reboot reason");
    assert!(k_mismatch.contains("6.12.5-arch1-1"));
    assert!(k_mismatch.contains("6.12.8-arch1-1"));
    assert!(detect_kernel_module_mismatch("6.12.5-arch1-1", &[]).is_none());

    // OSTree admin status: booted is first => NO reboot required (rollback is normal!)
    let ostree_clean = "\
* fedora 111111111111.0
Version: 41.20260410.0
  fedora 000000000000.0 (rollback)
Version: 41.20260401.0
";
    assert!(parse_ostree_admin_status(ostree_clean).is_none());

    // OSTree admin status: staged pending deployment above booted => reboot required
    let ostree_pending = concat!(
        "  fedora 222222222222.0\n",
        "    Version: 41.20260420.0\n",
        "* fedora 111111111111.0\n",
        "    Version: 41.20260410.0\n",
    );
    let pending_reason =
        parse_ostree_admin_status(ostree_pending).expect("pending ostree deployment");
    assert!(pending_reason.contains("222222222222.0"));

    // BLS + /proc/cmdline OSTree detector
    let cmdline = "BOOT_IMAGE=/vmlinuz ostree=/ostree/boot.1/fedora/aaa/0 quiet";
    assert!(
        detect_ostree_pending_bls(
            cmdline,
            &[
                (1, "/ostree/boot.0/fedora/old/0".into()),
                (2, "/ostree/boot.1/fedora/aaa/0".into()),
            ]
        )
        .is_none()
    );
    let bls_pending = detect_ostree_pending_bls(
        cmdline,
        &[
            (2, "/ostree/boot.1/fedora/aaa/0".into()),
            (3, "/ostree/boot.0/fedora/bbb/0".into()),
        ],
    )
    .expect("newer BLS entry should trigger pending reason");
    assert!(bls_pending.contains("/ostree/boot.0/fedora/bbb/0"));
}

#[test]
fn detect_reboot_required_from_fixture_fs_combines_and_dedups_signals() {
    let root = unique_temp_dir("reboot-fs");
    let run_reboot = root.join("run_reboot");
    let var_run_reboot = root.join("var_run_reboot");
    let run_pkgs = root.join("run_pkgs");
    let var_run_pkgs = root.join("var_run_pkgs");
    let ostree_deploy = root.join("ostree_deploy");
    let cmdline = root.join("cmdline");
    let bls_dir = root.join("bls");
    let osrelease = root.join("osrelease");
    let lib_modules = root.join("modules");

    fs::write(&run_reboot, "*** System restart required ***\n").unwrap();
    fs::write(&var_run_reboot, "*** System restart required ***\n").unwrap();
    fs::write(&run_pkgs, "linux-base\n").unwrap();
    fs::create_dir_all(&ostree_deploy).unwrap();
    fs::create_dir_all(&bls_dir).unwrap();
    fs::write(&cmdline, "ostree=/ostree/boot.0/fedora/cur/0 quiet").unwrap();
    fs::write(
        bls_dir.join("ostree-2.conf"),
        "title Fedora\nversion 2\noptions ostree=/ostree/boot.1/fedora/new/0 quiet\n",
    )
    .unwrap();
    fs::write(&osrelease, "6.11.0-1-generic\n").unwrap();
    fs::create_dir_all(lib_modules.join("6.12.0-1-generic")).unwrap();

    let (req, reasons) = detect_reboot_required_from(
        &run_reboot,
        &var_run_reboot,
        &run_pkgs,
        &var_run_pkgs,
        &ostree_deploy,
        &cmdline,
        &bls_dir,
        &osrelease,
        &lib_modules,
    );
    assert!(req);
    assert_eq!(reasons.len(), 3, "expected 3 distinct reasons: {reasons:?}");
    assert!(reasons[0].contains("linux-base"));
    assert!(reasons[1].contains("OSTree"));
    assert!(reasons[2].contains("6.11.0-1-generic"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn sys_power_state_ip_broadcast_ethtool_and_sysfs_wol_parsers_work() {
    assert!(parse_sys_power_state_supports_suspend("freeze mem disk\n"));
    assert!(parse_sys_power_state_supports_suspend("mem\n"));
    assert!(!parse_sys_power_state_supports_suspend("freeze disk\n"));
    assert!(!parse_sys_power_state_supports_suspend(""));

    let ip_out = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: enp3s0    inet 192.168.1.42/24 brd 192.168.1.255 scope global dynamic noprefixroute enp3s0\\       valid_lft 86000sec preferred_lft 86000sec
3: wlp4s0    inet 10.0.0.15/24 metric 600 brd 10.0.0.255 scope global dynamic wlp4s0\\       valid_lft 43200sec preferred_lft 43200sec
4: eth0@if5  inet 172.17.0.2/16 brd 172.17.255.255 scope global eth0\\       valid_lft forever preferred_lft forever
";
    let brds = parse_ip_addr_broadcasts(ip_out);
    assert_eq!(
        brds.get("enp3s0").map(String::as_str),
        Some("192.168.1.255")
    );
    assert_eq!(brds.get("wlp4s0").map(String::as_str), Some("10.0.0.255"));
    assert_eq!(brds.get("eth0").map(String::as_str), Some("172.17.255.255"));
    assert!(!brds.contains_key("lo"));

    let ethtool_enabled = "\
Settings for enp3s0:
\tSupported ports: [ TP ]
\tSupports Wake-on: pumbg
\tWake-on: g
\tLink detected: yes
";
    assert_eq!(
        parse_ethtool_wol(ethtool_enabled),
        (
            Some(true),
            Some(true),
            Some("Supports Wake-on: pumbg; Wake-on: g".into())
        )
    );

    let ethtool_disabled = "\
Settings for wlp4s0:
\tSupports Wake-on: pg
\tWake-on: d
";
    assert_eq!(
        parse_ethtool_wol(ethtool_disabled),
        (
            Some(true),
            Some(false),
            Some("Supports Wake-on: pg; Wake-on: d".into())
        )
    );

    // Synthetic /sys/class/net fixture: physical NIC kept, loopback & virtual docker0 skipped.
    let sys_net = unique_temp_dir("sys-net");
    let enp = sys_net.join("enp3s0");
    fs::create_dir_all(enp.join("device")).unwrap();
    fs::write(enp.join("type"), "1\n").unwrap();
    fs::write(enp.join("address"), "AA:BB:CC:11:22:33\n").unwrap();
    fs::write(enp.join("operstate"), "up\n").unwrap();

    let lo = sys_net.join("lo");
    fs::create_dir_all(&lo).unwrap();
    fs::write(lo.join("type"), "772\n").unwrap();
    fs::write(lo.join("address"), "00:00:00:00:00:00\n").unwrap();

    let docker = sys_net.join("docker0");
    fs::create_dir_all(&docker).unwrap(); // no `device` -> virtual bridge
    fs::write(docker.join("type"), "1\n").unwrap();
    fs::write(docker.join("address"), "02:42:ac:11:00:01\n").unwrap();

    let zero_mac = sys_net.join("enp9s0");
    fs::create_dir_all(zero_mac.join("device")).unwrap();
    fs::write(zero_mac.join("type"), "1\n").unwrap();
    fs::write(zero_mac.join("address"), "00:00:00:00:00:00\n").unwrap();

    let nics = scan_wol_nics_from(&sys_net, &brds, |iface| {
        if iface == "enp3s0" {
            Some(ethtool_enabled.to_owned())
        } else {
            None
        }
    });
    assert_eq!(nics.len(), 1);
    assert_eq!(nics[0].interface, "enp3s0");
    assert_eq!(nics[0].mac, "aa:bb:cc:11:22:33");
    assert_eq!(nics[0].ipv4_broadcast.as_deref(), Some("192.168.1.255"));
    assert_eq!(nics[0].wol_capable, Some(true));
    assert_eq!(nics[0].wol_enabled, Some(true));
    assert!(
        nics[0]
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("operstate=up")
    );

    let _ = fs::remove_dir_all(&sys_net);
}

#[test]
fn power_actions_cover_init_commands_dry_run_elevation_and_cancel() {
    let sched = PowerActionScheduler::new();

    // Systemd dry-run
    let dry_sd =
        execute_power_action(InitSystem::Systemd, false, &sched, "reboot", 10, true).unwrap();
    assert!(dry_sd.dry_run);
    assert_eq!(dry_sd.outcome, "planned_dry_run");
    assert_eq!(dry_sd.namespace, "system.power.reboot");
    assert_eq!(dry_sd.native_action.as_deref(), Some("systemctl reboot"));
    assert!(dry_sd.elevation_required);
    assert!(sched.pending().is_none());

    // OpenRC / runit command selection
    let dry_openrc =
        execute_power_action(InitSystem::OpenRc, false, &sched, "shutdown", 5, true).unwrap();
    assert_eq!(dry_openrc.native_action.as_deref(), Some("poweroff"));

    let dry_runit = execute_power_action(InitSystem::Runit, false, &sched, "suspend", 1, true);
    match native_power_command(InitSystem::Runit, "suspend") {
        Some((_, _, action)) => {
            assert_eq!(dry_runit.unwrap().native_action.as_deref(), Some(action))
        }
        None => assert!(matches!(
            dry_runit,
            Err(S2Error::CapabilityUnavailable { .. })
        )),
    }

    // Elevation check on live reboot/shutdown/cancel
    for act in ["reboot", "shutdown", "cancel"] {
        let err =
            execute_power_action(InitSystem::Systemd, false, &sched, act, 5, false).unwrap_err();
        match err {
            S2Error::Adapter(msg) => assert!(
                msg.contains("elevation required"),
                "expected elevation error for `{act}`, got: {msg}"
            ),
            other => panic!("expected Adapter error for `{act}`, got {other:?}"),
        }
    }

    // Live schedule + cancel roundtrip (long delay immediately cancelled before execution)
    let live =
        execute_power_action(InitSystem::Systemd, true, &sched, "reboot", 60, false).unwrap();
    assert!(!live.dry_run);
    assert_eq!(live.outcome, "scheduled");
    assert!(sched.pending().is_some());

    let cancelled =
        execute_power_action(InitSystem::Systemd, true, &sched, "cancel", 0, false).unwrap();
    assert_eq!(cancelled.outcome, "applied");
    assert!(sched.pending().is_none());

    // Unknown action rejected honestly
    let bad = execute_power_action(InitSystem::Systemd, true, &sched, "explode", 0, true);
    assert!(matches!(bad, Err(S2Error::CapabilityUnavailable { .. })));
}
