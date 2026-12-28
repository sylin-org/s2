use crate::capabilities::capability_unavailable;
use crate::command::{CMD_TIMEOUT, PROBE_TIMEOUT, command_in_path, non_empty_env, run_cmd_capture};
use crate::probe::{ClockBackend, LinuxNamespaceProbe};
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespacePath, NamespaceReadReport, NamespaceReceipt,
    NamespaceSensitivity, NamespaceValue,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;

use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Parsed NTP synchronization status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NtpStatus {
    pub synced: bool,
    pub server: String,
}

/// Formats a Unix epoch timestamp (seconds) into ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`)
/// using Howard Hinnant's civil-from-days algorithm (pure Rust, zero external crates).
pub fn format_unix_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Normalizes `date +%Y-%m-%dT%H:%M:%S%z` offsets (`+0530` -> `+05:30`, `-0400` -> `-04:00`).
pub fn normalize_iso8601_offset(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 5 {
        let split = s.len() - 5;
        let tail = &s[split..];
        let b = tail.as_bytes();
        if (b[0] == b'+' || b[0] == b'-')
            && b[1].is_ascii_digit()
            && b[2].is_ascii_digit()
            && b[3].is_ascii_digit()
            && b[4].is_ascii_digit()
        {
            return format!("{}:{}", &s[..split + 3], &s[split + 3..]);
        }
    }
    s.to_owned()
}

/// Extracts an IANA timezone identifier from an `/etc/localtime` symlink target path
/// (e.g. `/usr/share/zoneinfo/America/New_York` -> `Some("America/New_York")`).
pub fn parse_localtime_symlink(target: &str) -> Option<String> {
    let normalized = target.trim().replace('\\', "/");
    let (_, after) = normalized.split_once("zoneinfo/")?;
    let stripped = after
        .strip_prefix("posix/")
        .or_else(|| after.strip_prefix("right/"))
        .unwrap_or(after)
        .trim_matches('/');
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_owned())
    }
}

/// Parses `key=value` output from `timedatectl show` or `timedatectl show-timesync`.
pub fn parse_timedatectl_kv(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    map
}

/// Extracts NTP sync state and upstream server from `timedatectl show` + `show-timesync` outputs.
pub fn parse_timedatectl_ntp(show_out: &str, timesync_out: &str) -> NtpStatus {
    let show = parse_timedatectl_kv(show_out);
    let ts = parse_timedatectl_kv(timesync_out);

    let synced = show
        .get("NTPSynchronized")
        .or_else(|| show.get("Synchronized"))
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "yes" | "true" | "1"));

    let server = ts
        .get("ServerName")
        .filter(|s| !s.is_empty())
        .or_else(|| ts.get("ServerAddress").filter(|s| !s.is_empty()))
        .or_else(|| {
            ts.get("FallbackNTPServers")
                .and_then(|s| s.split_whitespace().next())
                .map(|_| ts.get("FallbackNTPServers").unwrap())
        })
        .cloned()
        .unwrap_or_default();

    // If fallback list had multiple space-separated servers, keep the first cleanly.
    let server = server.split_whitespace().next().unwrap_or("").to_owned();

    NtpStatus { synced, server }
}

/// Parses `chronyc tracking` output into [`NtpStatus`].
pub fn parse_chronyc_tracking(output: &str) -> NtpStatus {
    let mut reference_id = String::new();
    let mut reference_hex = String::new();
    let mut stratum: Option<u32> = None;
    let mut leap_status = String::new();

    for line in output.lines() {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key_low = key.trim().to_ascii_lowercase();
        let val = val.trim();
        match key_low.as_str() {
            "reference id" => {
                if let Some((hex, rest)) = val.split_once('(') {
                    reference_hex = hex.trim().to_owned();
                    let host = rest.trim_end_matches(')').trim();
                    if !host.is_empty() {
                        reference_id = host.to_owned();
                    }
                } else {
                    reference_hex = val.to_owned();
                }
            }
            "stratum" => {
                stratum = val.parse::<u32>().ok();
            }
            "leap status" => {
                leap_status = val.to_ascii_lowercase();
            }
            _ => {}
        }
    }

    let is_zero_ref = reference_hex == "00000000" || reference_hex.is_empty();
    let leap_ok = !leap_status.is_empty()
        && !leap_status.contains("not synchronised")
        && !leap_status.contains("not synchronized");
    let stratum_ok = stratum.is_some_and(|s| s > 0 && s < 16);
    let synced = leap_ok && stratum_ok && !is_zero_ref;

    let server = if !reference_id.is_empty() {
        reference_id
    } else if !is_zero_ref {
        reference_hex
    } else {
        String::new()
    };

    NtpStatus { synced, server }
}

/// Parses Alpine/OpenRC `/etc/conf.d/ntpd` and extracts the first `-p <host>` server from
/// `NTPD_OPTS=...`, handling single/double quotes and ignoring `#` comments.
pub fn parse_alpine_confd_ntpd_server(content: &str) -> Option<String> {
    let mut server = None;
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = trimmed
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(trimmed);
        let Some(raw_rhs) = line.strip_prefix("NTPD_OPTS=") else {
            continue;
        };
        let rhs = raw_rhs.trim_start();
        let opts = if let Some(after_q) = rhs.strip_prefix('"') {
            after_q.split('"').next().unwrap_or("")
        } else if let Some(after_q) = rhs.strip_prefix('\'') {
            after_q.split('\'').next().unwrap_or("")
        } else {
            rhs.split('#').next().unwrap_or("").trim()
        };

        let mut tokens = opts.split_whitespace();
        while let Some(tok) = tokens.next() {
            if tok == "-p" {
                if let Some(next_tok) = tokens.next() {
                    let candidate = next_tok.trim_matches(|c| c == '"' || c == '\'');
                    if !candidate.is_empty() && !candidate.starts_with('-') {
                        server = Some(candidate.to_owned());
                        break;
                    }
                }
            } else if let Some(attached) = tok.strip_prefix("-p") {
                let candidate = attached.trim_matches(|c| c == '"' || c == '\'');
                if !candidate.is_empty() && !candidate.starts_with('-') {
                    server = Some(candidate.to_owned());
                    break;
                }
            }
        }
    }
    server
}

/// Parses `/etc/ntp.conf` and extracts the first non-comment `server <host>` or `pool <host>` entry.
pub fn parse_ntp_conf_server(content: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(directive) = parts.next() else {
            continue;
        };
        if !directive.eq_ignore_ascii_case("server") && !directive.eq_ignore_ascii_case("pool") {
            continue;
        }
        let mut next = parts.next();
        if matches!(next, Some("-4" | "-6")) {
            next = parts.next();
        }
        if let Some(host) = next {
            let candidate = host.trim_matches(|c| c == '"' || c == '\'');
            if !candidate.is_empty() && !candidate.starts_with('-') {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

pub(crate) fn resolve_openrc_ntpd_status(
    ntpd_running: bool,
    confd_content: Option<&str>,
    ntp_conf_content: Option<&str>,
) -> NtpStatus {
    if !ntpd_running {
        return NtpStatus::default();
    }
    let server = confd_content
        .and_then(parse_alpine_confd_ntpd_server)
        .or_else(|| ntp_conf_content.and_then(parse_ntp_conf_server))
        .unwrap_or_default();
    NtpStatus {
        synced: false,
        server,
    }
}

fn is_ntpd_process_running() -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(comm) = fs::read_to_string(entry.path().join("comm"))
            && comm.trim() == "ntpd"
        {
            return true;
        }
    }
    false
}

fn is_openrc_ntpd_running() -> bool {
    std::path::Path::new("/run/openrc/started/ntpd").exists() || is_ntpd_process_running()
}

fn read_clock_timestamps() -> (String, String) {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let utc = format_unix_utc(unix_secs);

    let local = if command_in_path("date") {
        run_cmd_capture("date", &["+%Y-%m-%dT%H:%M:%S%z"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .map(|o| normalize_iso8601_offset(&String::from_utf8_lossy(&o.stdout)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| utc.clone())
    } else {
        utc.clone()
    };

    (utc, local)
}

fn read_host_timezone() -> String {
    if let Ok(target) = fs::read_link("/etc/localtime")
        && let Some(tz) = parse_localtime_symlink(&target.to_string_lossy())
    {
        return tz;
    }
    if let Ok(content) = fs::read_to_string("/etc/timezone") {
        let tz = content.trim();
        if !tz.is_empty() {
            return tz.to_owned();
        }
    }
    if command_in_path("timedatectl")
        && let Ok(out) = run_cmd_capture(
            "timedatectl",
            &["show", "-p", "Timezone", "--value"],
            PROBE_TIMEOUT,
        )
        && out.success
    {
        let tz = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !tz.is_empty() {
            return tz;
        }
    }
    if let Some(tz) = non_empty_env("TZ") {
        let stripped = tz.strip_prefix(':').unwrap_or(&tz).trim();
        if !stripped.is_empty() {
            return stripped.to_owned();
        }
    }
    "UTC".to_owned()
}

fn read_host_ntp_status() -> NtpStatus {
    let mut status = NtpStatus::default();
    let has_timedatectl = command_in_path("timedatectl");
    let has_chronyc = command_in_path("chronyc");

    if has_timedatectl {
        let show_out = run_cmd_capture("timedatectl", &["show"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let ts_out = run_cmd_capture("timedatectl", &["show-timesync"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if !show_out.is_empty() || !ts_out.is_empty() {
            status = parse_timedatectl_ntp(&show_out, &ts_out);
        }
    }

    if (!status.synced || status.server.is_empty())
        && has_chronyc
        && let Ok(out) = run_cmd_capture("chronyc", &["tracking"], PROBE_TIMEOUT)
        && out.success
    {
        let chrony = parse_chronyc_tracking(&String::from_utf8_lossy(&out.stdout));
        if chrony.synced {
            status.synced = true;
        }
        if !chrony.server.is_empty() {
            status.server = chrony.server;
        }
    }

    if !status.synced && is_openrc_ntpd_running() {
        let confd = fs::read_to_string("/etc/conf.d/ntpd").ok();
        let ntp_conf = fs::read_to_string("/etc/ntp.conf").ok();
        let mut ntp = resolve_openrc_ntpd_status(true, confd.as_deref(), ntp_conf.as_deref());
        // Daemon presence is not proof of kernel synchronization (STA_UNSYNC).
        ntp.synced = crate::sysfs::command("adjtimex", &[], PROBE_TIMEOUT)
            .and_then(|text| {
                text.lines().find_map(|line| {
                    line.trim()
                        .strip_prefix("status:")?
                        .split_whitespace()
                        .next()?
                        .parse::<u32>()
                        .ok()
                })
            })
            .is_some_and(|flags| flags & 0x40 == 0);
        return ntp;
    }

    status
}

pub(crate) fn get_clock_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let backend = probe.clock.label().to_owned();
    match path.canonical.as_str() {
        "system.clock" => {
            let (utc, local) = read_clock_timestamps();
            let tz = read_host_timezone();
            let ntp = read_host_ntp_status();
            let mut entries = BTreeMap::new();
            entries.insert("utc".into(), json!(utc));
            entries.insert("local".into(), json!(local));
            entries.insert("timezone".into(), json!(tz));
            entries.insert("ntp.synced".into(), json!(ntp.synced));
            entries.insert("ntp.server".into(), json!(ntp.server));
            Ok(NamespaceReadReport {
                namespace: "system.clock".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        "system.clock.utc" => {
            let (utc, _) = read_clock_timestamps();
            Ok(NamespaceReadReport {
                namespace: "system.clock.utc".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::DateTime { value: utc },
            })
        }
        "system.clock.local" => {
            let (_, local) = read_clock_timestamps();
            Ok(NamespaceReadReport {
                namespace: "system.clock.local".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::DateTime { value: local },
            })
        }
        "system.clock.timezone" => Ok(NamespaceReadReport {
            namespace: "system.clock.timezone".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Privileged,
            backend,
            value: NamespaceValue::String {
                value: read_host_timezone(),
            },
        }),
        "system.clock.ntp.synced" => Ok(NamespaceReadReport {
            namespace: "system.clock.ntp.synced".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::Bool {
                value: read_host_ntp_status().synced,
            },
        }),
        "system.clock.ntp.server" => Ok(NamespaceReadReport {
            namespace: "system.clock.ntp.server".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::String {
                value: read_host_ntp_status().server,
            },
        }),
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("clock property `{other}` is not registered on this host"),
        )),
    }
}

fn is_valid_timezone_token(tz: &str) -> bool {
    !tz.is_empty()
        && !tz.contains("..")
        && !tz.starts_with('/')
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b'.'))
}

fn is_valid_host_token(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

pub(crate) fn set_clock_namespace(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    match path.canonical.as_str() {
        "system.clock.timezone" => {
            let tz = args
                .first()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| S2Error::Parse {
                    message: "missing timezone value for `system.clock.timezone`".into(),
                    hint: "Example: `s2 set clock.timezone UTC --dry-run`".into(),
                })?;
            if !is_valid_timezone_token(tz) {
                return Err(S2Error::Query {
                    domain: "system.clock.timezone".into(),
                    message: format!("invalid IANA timezone identifier `{tz}`"),
                    hint: "Expected a valid IANA timezone such as `UTC` or `America/New_York`."
                        .into(),
                });
            }

            let prev_tz = read_host_timezone();
            let native_cmd = format!("timedatectl set-timezone {tz}");
            let backend = probe.clock.label().to_owned();

            if dry_run {
                return Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend,
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: Some(json!(prev_tz)),
                    current: Some(json!(tz)),
                    message: format!(
                        "Dry-run plan: would set host timezone -> `{tz}` via `{native_cmd}` (requires elevation)"
                    ),
                    native_action: Some(native_cmd),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                });
            }

            let started = Instant::now();
            if !command_in_path("timedatectl") {
                return Err(S2Error::Adapter(
                    "cannot set timezone: `timedatectl` is not installed on this host".into(),
                ));
            }
            let out = run_cmd_capture("timedatectl", &["set-timezone", tz], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            let elapsed_ms = started.elapsed().as_millis() as u64;

            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let auth_err = stderr.to_ascii_lowercase().contains("access denied")
                    || stderr.to_ascii_lowercase().contains("permission denied")
                    || stderr.to_ascii_lowercase().contains("authentication");
                return Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run: false,
                    outcome: if auth_err {
                        "elevation_required".into()
                    } else {
                        "failed".into()
                    },
                    backend,
                    elevation_required: true,
                    elapsed_ms,
                    previous: Some(json!(prev_tz)),
                    current: Some(json!(read_host_timezone())),
                    message: if stderr.is_empty() {
                        format!("`{native_cmd}` failed")
                    } else {
                        format!("`{native_cmd}` failed: {stderr}")
                    },
                    native_action: Some(native_cmd),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                });
            }

            Ok(NamespaceReceipt {
                namespace: "system.clock.timezone".into(),
                verb: "set".into(),
                dry_run: false,
                outcome: "applied".into(),
                backend,
                elevation_required: true,
                elapsed_ms,
                previous: Some(json!(prev_tz)),
                current: Some(json!(tz)),
                message: format!("Set host timezone -> `{tz}`"),
                native_action: Some(native_cmd),
                inspect_cmd: Some("s2 get system.clock.timezone".into()),
            })
        }
        "system.clock"
        | "system.clock.utc"
        | "system.clock.local"
        | "system.clock.ntp.synced"
        | "system.clock.ntp.server" => Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: format!("capability `{}` is read-only (`access=ro`)", path.canonical),
            hint: format!("Read it with `s2 get {}`.", path.canonical),
        }),
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("capability `{other}` is not writable on this host"),
        )),
    }
}

pub(crate) fn run_clock_sync(
    probe: &LinuxNamespaceProbe,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let server = args.first().map(|s| s.trim()).filter(|s| !s.is_empty());
    if let Some(srv) = server
        && !is_valid_host_token(srv)
    {
        return Err(S2Error::Query {
            domain: "system.clock.sync".into(),
            message: format!("invalid NTP server host `{srv}`"),
            hint: "Expected a hostname or IP address (e.g. `pool.ntp.org`).".into(),
        });
    }

    let prev = read_host_ntp_status();
    let has_chronyc = command_in_path("chronyc");
    let has_systemctl = command_in_path("systemctl");
    let openrc = command_in_path("rc-service") && std::path::Path::new("/etc/init.d/ntpd").exists();

    let (program, cmd_args, base_action): (&str, Vec<&str>, String) =
        if probe.clock == ClockBackend::Chronyc || has_chronyc {
            ("chronyc", vec!["makestep"], "chronyc makestep".into())
        } else if openrc {
            (
                "rc-service",
                vec!["ntpd", "restart"],
                "rc-service ntpd restart".into(),
            )
        } else if probe.clock == ClockBackend::SystemdTimedatectl || has_systemctl {
            (
                "systemctl",
                vec!["restart", "systemd-timesyncd"],
                "systemctl restart systemd-timesyncd".into(),
            )
        } else {
            (
                "chronyc",
                vec!["makestep"],
                "chronyc makestep || systemctl restart systemd-timesyncd".into(),
            )
        };

    let native_action = match server {
        Some(srv) => format!("{base_action} (requested server: {srv})"),
        None => base_action,
    };
    let backend = probe.clock.label().to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(json!({
                "ntp.synced": prev.synced,
                "ntp.server": prev.server,
            })),
            current: Some(json!({
                "ntp.synced": true,
                "ntp.server": server.unwrap_or(&prev.server),
            })),
            message: match server {
                Some(srv) => format!(
                    "Dry-run plan: would trigger NTP clock sync via `{native_action}` (note: custom server `{srv}` requires NTP daemon config; requires elevation)"
                ),
                None => format!(
                    "Dry-run plan: would trigger NTP clock sync via `{native_action}` (requires elevation)"
                ),
            },
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    if !has_chronyc && !has_systemctl && !openrc {
        return Err(S2Error::Adapter(
            "cannot trigger NTP sync: no chronyc, OpenRC ntpd or systemd-timesyncd provider is available".into(),
        ));
    }

    let started = Instant::now();
    let out = run_cmd_capture(program, &cmd_args, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let after = read_host_ntp_status();

    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let auth_err = stderr.to_ascii_lowercase().contains("permission denied")
            || stderr.to_ascii_lowercase().contains("access denied")
            || stderr.to_ascii_lowercase().contains("not authorised")
            || stderr.to_ascii_lowercase().contains("authentication");
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: if auth_err {
                "elevation_required".into()
            } else {
                "failed".into()
            },
            backend,
            elevation_required: true,
            elapsed_ms,
            previous: Some(json!({
                "ntp.synced": prev.synced,
                "ntp.server": prev.server,
            })),
            current: Some(json!({
                "ntp.synced": after.synced,
                "ntp.server": after.server,
            })),
            message: if stderr.is_empty() {
                format!("NTP sync `{native_action}` failed")
            } else {
                format!("NTP sync `{native_action}` failed: {stderr}")
            },
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    Ok(NamespaceReceipt {
        namespace: "system.clock.sync".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: true,
        elapsed_ms,
        previous: Some(json!({
            "ntp.synced": prev.synced,
            "ntp.server": prev.server,
        })),
        current: Some(json!({
            "ntp.synced": after.synced,
            "ntp.server": after.server,
        })),
        message: match server {
            Some(srv) => format!(
                "Triggered NTP clock resynchronization via `{program}` (server hint `{srv}`)"
            ),
            None => format!("Triggered NTP clock resynchronization via `{program}`"),
        },
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.clock".into()),
    })
}

#[cfg(test)]
mod tests;
