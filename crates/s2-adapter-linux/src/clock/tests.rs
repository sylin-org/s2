use crate::clock::{
    NtpStatus, format_unix_utc, normalize_iso8601_offset, parse_alpine_confd_ntpd_server,
    parse_chronyc_tracking, parse_localtime_symlink, parse_ntp_conf_server, parse_timedatectl_ntp,
    resolve_openrc_ntpd_status,
};

#[test]
fn clock_parsers_handle_unix_utc_offset_localtime_timedatectl_and_chronyc() {
    assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(format_unix_utc(1_776_427_200), "2026-04-17T12:00:00Z");
    assert_eq!(
        normalize_iso8601_offset("2026-04-17T08:00:00-0400"),
        "2026-04-17T08:00:00-04:00"
    );
    assert_eq!(
        normalize_iso8601_offset("2026-04-17T17:30:00+0530"),
        "2026-04-17T17:30:00+05:30"
    );
    assert_eq!(
        normalize_iso8601_offset("2026-04-17T12:00:00Z"),
        "2026-04-17T12:00:00Z"
    );

    assert_eq!(
        parse_localtime_symlink("/usr/share/zoneinfo/America/New_York").as_deref(),
        Some("America/New_York")
    );
    assert_eq!(
        parse_localtime_symlink("../usr/share/zoneinfo/posix/Europe/Berlin").as_deref(),
        Some("Europe/Berlin")
    );
    assert_eq!(
        parse_localtime_symlink("/usr/share/zoneinfo/UTC").as_deref(),
        Some("UTC")
    );
    // NixOS symlinks `/etc/localtime -> /etc/zoneinfo/<IANA>` without `/usr/share`.
    assert_eq!(
        parse_localtime_symlink("/etc/zoneinfo/America/New_York").as_deref(),
        Some("America/New_York")
    );

    let show_out = "Timezone=America/New_York\nNTP=yes\nNTPSynchronized=yes\n";
    let ts_out = "ServerName=0.debian.pool.ntp.org\nServerAddress=203.0.113.10\n";
    let ntp = parse_timedatectl_ntp(show_out, ts_out);
    assert!(ntp.synced);
    assert_eq!(ntp.server, "0.debian.pool.ntp.org");

    let chrony_ok = "\
Reference ID    : CB00710A (ntp.ubuntu.com)
Stratum         : 3
Leap status     : Normal
";
    let c_ok = parse_chronyc_tracking(chrony_ok);
    assert!(c_ok.synced);
    assert_eq!(c_ok.server, "ntp.ubuntu.com");

    let chrony_unsynced = "\
Reference ID    : 00000000 ()
Stratum         : 0
Leap status     : Not synchronised
";
    let c_no = parse_chronyc_tracking(chrony_unsynced);
    assert!(!c_no.synced);
    assert!(c_no.server.is_empty());
}

#[test]
fn alpine_busybox_openrc_ntpd_parsers_and_posix_clock_status() {
    // Standard Alpine `/etc/conf.d/ntpd`
    let alpine_confd = "\
# Configuration for /etc/init.d/ntpd
# NTPD_OPTS=\"-N -p commented.example\"
NTPD_OPTS=\"-N -p pool.ntp.org\"
";
    assert_eq!(
        parse_alpine_confd_ntpd_server(alpine_confd),
        Some("pool.ntp.org".to_owned())
    );

    // Single quotes, multiple -p flags, inline comment
    let single_quoted =
        "NTPD_OPTS='-N -p 0.alpine.pool.ntp.org -p 1.alpine.pool.ntp.org' # upstream";
    assert_eq!(
        parse_alpine_confd_ntpd_server(single_quoted),
        Some("0.alpine.pool.ntp.org".to_owned())
    );

    // Attached `-p<host>` and `export` form
    assert_eq!(
        parse_alpine_confd_ntpd_server("export NTPD_OPTS=\"-N -ptime.cloudflare.com\""),
        Some("time.cloudflare.com".to_owned())
    );

    // Missing `-p` or empty
    assert_eq!(parse_alpine_confd_ntpd_server("NTPD_OPTS=\"-N\""), None);
    assert_eq!(parse_alpine_confd_ntpd_server("NTPD_OPTS=\"-N -p\""), None);
    assert_eq!(parse_alpine_confd_ntpd_server("# comment only\n"), None);

    // `/etc/ntp.conf` server / pool parsing
    let ntp_conf = "\
# /etc/ntp.conf
driftfile /var/lib/ntp/ntp.drift
# server ignored.example
pool 0.alpine.pool.ntp.org iburst
server time.cloudflare.com iburst
";
    assert_eq!(
        parse_ntp_conf_server(ntp_conf),
        Some("0.alpine.pool.ntp.org".to_owned())
    );

    let ntp_conf_server = "\
# ipv4 server directive
server -4 time.nist.gov iburst
";
    assert_eq!(
        parse_ntp_conf_server(ntp_conf_server),
        Some("time.nist.gov".to_owned())
    );
    assert_eq!(
        parse_ntp_conf_server("# no active servers\ndriftfile /var/lib/ntp/drift\n"),
        None
    );

    // PosixClock fallback resolution: conf.d -> ntp.conf -> empty (when running), false when stopped
    assert_eq!(
        resolve_openrc_ntpd_status(true, Some(alpine_confd), Some(ntp_conf)),
        NtpStatus {
            synced: false,
            server: "pool.ntp.org".to_owned(),
        }
    );
    assert_eq!(
        resolve_openrc_ntpd_status(true, Some("NTPD_OPTS=\"-N\""), Some(ntp_conf)),
        NtpStatus {
            synced: false,
            server: "0.alpine.pool.ntp.org".to_owned(),
        }
    );
    assert_eq!(
        resolve_openrc_ntpd_status(true, None, None),
        NtpStatus {
            synced: false,
            server: String::new(),
        }
    );
    assert_eq!(
        resolve_openrc_ntpd_status(false, Some(alpine_confd), Some(ntp_conf)),
        NtpStatus {
            synced: false,
            server: String::new(),
        }
    );
}
