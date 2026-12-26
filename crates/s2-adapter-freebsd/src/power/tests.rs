use super::*;
use crate::substrate::execute_substrate_restart_with_rc;

const FREEBSD_IFCONFIG_FIXTURE: &str = "\
re0: flags=1008843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST,LOWER_UP> metric 0 mtu 1500
\toptions=8209b<RXCSUM,TXCSUM,VLAN_MTU,VLAN_HWTAGGING,VLAN_HWCSUM,WOL_MAGIC,LINKSTATE>
\tcapabilities=8209b<RXCSUM,TXCSUM,VLAN_MTU,VLAN_HWTAGGING,VLAN_HWCSUM,WOL_MAGIC,LINKSTATE>
\tether 1c:69:7a:09:2b:4d
\tinet 192.168.1.55 netmask 0xffffff00 broadcast 192.168.1.255
\tinet6 fe80::1e69:7aff:fe09:2b4d%re0 prefixlen 64 scopeid 0x1
\tmedia: Ethernet autoselect (1000baseT <full-duplex>)
\tstatus: active
\tnd6 options=23<PERFORMNUD,ACCEPT_RTADV,AUTO_LINKLOCAL>
igb0: flags=8843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> metric 0 mtu 1500
\toptions=4e507bb<RXCSUM,TXCSUM,VLAN_MTU,VLAN_HWTAGGING,JUMBO_MTU,VLAN_HWCSUM>
\tcapabilities=4f53fbb<RXCSUM,TXCSUM,VLAN_MTU,WOL_UCAST,WOL_MCAST,WOL_MAGIC,NETMAP>
\tether 00:1B:21:AB:CD:EF
\tinet 10.0.0.12 netmask 0xffffff00 broadcast 10.0.0.255
vtnet0: flags=8863<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> metric 0 mtu 1500
\toptions=4c07bb<RXCSUM,TXCSUM,VLAN_MTU,LRO>
\tcapabilities=4c07bb<RXCSUM,TXCSUM,VLAN_MTU,LRO>
\tether 52:54:00:12:34:56
\tinet 172.16.0.10 netmask 0xffffff00 broadcast 172.16.0.255
lo0: flags=1008049<UP,LOOPBACK,RUNNING,MULTICAST> metric 0 mtu 16384
\toptions=680003<RXCSUM,TXCSUM,LINKSTATE>
\tinet 127.0.0.1 netmask 0xff000000
\tgroups: lo
";

#[test]
fn parses_ifconfig_wol_nics_and_skips_loopback() {
    let nics = parse_ifconfig_wol(FREEBSD_IFCONFIG_FIXTURE);
    assert_eq!(nics.len(), 3, "loopback lo0 must be skipped");

    // re0: WOL_MAGIC enabled in options
    assert_eq!(nics[0].interface, "re0");
    assert_eq!(nics[0].mac, "1c:69:7a:09:2b:4d");
    assert_eq!(nics[0].ipv4_broadcast.as_deref(), Some("192.168.1.255"));
    assert_eq!(nics[0].wol_capable, Some(true));
    assert_eq!(nics[0].wol_enabled, Some(true));

    // igb0: WOL_MAGIC supported in capabilities, disabled in options
    assert_eq!(nics[1].interface, "igb0");
    assert_eq!(nics[1].mac, "00:1b:21:ab:cd:ef");
    assert_eq!(nics[1].ipv4_broadcast.as_deref(), Some("10.0.0.255"));
    assert_eq!(nics[1].wol_capable, Some(true));
    assert_eq!(nics[1].wol_enabled, Some(false));
    assert!(
        nics[1]
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("ifconfig igb0 wol_magic"))
    );

    // vtnet0: neither options nor capabilities advertise WOL_MAGIC
    assert_eq!(nics[2].interface, "vtnet0");
    assert_eq!(nics[2].mac, "52:54:00:12:34:56");
    assert_eq!(nics[2].ipv4_broadcast.as_deref(), Some("172.16.0.255"));
    assert_eq!(nics[2].wol_capable, Some(false));
    assert_eq!(nics[2].wol_enabled, Some(false));
}

#[test]
fn detects_freebsd_version_kernel_userland_reboot_required() {
    let (req_same, reasons_same) =
        parse_freebsd_version_reboot(Some("14.2-RELEASE-p3\n"), Some("14.2-RELEASE-p3\n"));
    assert!(!req_same);
    assert!(reasons_same.is_empty());

    let (req_diff, reasons_diff) =
        parse_freebsd_version_reboot(Some("14.2-RELEASE-p1\n"), Some("14.2-RELEASE-p3\n"));
    assert!(req_diff);
    assert_eq!(reasons_diff.len(), 1);
    assert!(reasons_diff[0].contains("14.2-RELEASE-p1"));
    assert!(reasons_diff[0].contains("14.2-RELEASE-p3"));

    let (req_missing, reasons_missing) = parse_freebsd_version_reboot(Some("14.2-RELEASE"), None);
    assert!(!req_missing);
    assert!(reasons_missing.is_empty());

    assert!(parse_acpi_supports_s3("S3 S4 S5\n"));
    assert!(parse_acpi_supports_s3("S1 s3 S5"));
    assert!(!parse_acpi_supports_s3("S4 S5\n"));
    assert!(!parse_acpi_supports_s3("NONE"));
}

#[test]
fn power_and_substrate_dry_run_and_elevation_receipts() {
    let scheduler = PowerActionScheduler::new();

    // Reboot dry-run
    let reboot = execute_power_action(false, &scheduler, "reboot", 5, true).unwrap();
    assert!(reboot.dry_run);
    assert_eq!(reboot.outcome, "planned_dry_run");
    assert_eq!(reboot.namespace, "system.power.reboot");
    assert_eq!(reboot.native_action.as_deref(), Some("shutdown -r now"));
    assert!(reboot.elevation_required);
    assert!(scheduler.pending().is_none());

    // Shutdown dry-run
    let shutdown = execute_power_action(false, &scheduler, "shutdown", 10, true).unwrap();
    assert_eq!(shutdown.outcome, "planned_dry_run");
    assert_eq!(shutdown.native_action.as_deref(), Some("shutdown -p now"));

    // Suspend dry-run
    let suspend = execute_power_action(false, &scheduler, "suspend", 1, true).unwrap();
    assert_eq!(suspend.outcome, "planned_dry_run");
    assert_eq!(suspend.native_action.as_deref(), Some("acpiconf -s 3"));

    // Non-elevated live execution is blocked upfront without scheduling
    let denied = execute_power_action(false, &scheduler, "reboot", 5, false).unwrap();
    assert!(!denied.dry_run);
    assert_eq!(denied.outcome, "elevation_required");
    assert!(scheduler.pending().is_none());

    // Cancel dry-run when nothing is pending
    let cancel_dry = execute_power_action(true, &scheduler, "cancel", 0, true).unwrap();
    assert_eq!(cancel_dry.outcome, "planned_dry_run");
    assert_eq!(cancel_dry.namespace, "system.power.cancel");

    // Cancel live when nothing is pending -> no_op
    let cancel_noop = execute_power_action(true, &scheduler, "cancel", 0, false).unwrap();
    assert_eq!(cancel_noop.outcome, "no_op");

    // Substrate restart: foreground (no rc.d script) -> CapabilityUnavailable
    let err = execute_substrate_restart_with_rc(false, true, true).unwrap_err();
    assert!(matches!(err, S2Error::CapabilityUnavailable { .. }));

    // Substrate restart: rc.d installed + dry-run
    let sub_dry = execute_substrate_restart_with_rc(true, false, true).unwrap();
    assert!(sub_dry.dry_run);
    assert_eq!(sub_dry.outcome, "planned_dry_run");
    assert_eq!(sub_dry.native_action.as_deref(), Some("service s2 restart"));
    assert!(sub_dry.elevation_required);

    // Substrate restart: rc.d installed + live without elevation
    let sub_denied = execute_substrate_restart_with_rc(true, false, false).unwrap();
    assert!(!sub_denied.dry_run);
    assert_eq!(sub_denied.outcome, "elevation_required");
}
