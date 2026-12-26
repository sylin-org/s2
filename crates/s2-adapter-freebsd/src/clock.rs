use crate::capabilities::capability_unavailable;
use crate::cmd::{CMD_TIMEOUT, PROBE_TIMEOUT, command_in_path, run_cmd_capture};
use crate::probe::FreeBsdNamespaceProbe;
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

/// Formats Unix epoch seconds into ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`) using
/// Howard Hinnant's civil-from-days algorithm.
pub fn format_unix_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Normalizes `date +%Y-%m-%dT%H:%M:%S%z` offsets (`-0500` -> `-05:00`).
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

/// Extracts an IANA timezone from an `/etc/localtime` symlink target path.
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

/// Parses `ntpq -pn` output, detecting the active system peer (`*<remote>`).
pub fn parse_ntpq_pn(output: &str) -> NtpStatus {
    for raw_line in output.lines() {
        if let Some(rest) = raw_line.strip_prefix('*')
            && let Some(remote) = rest.split_whitespace().next()
            && !remote.is_empty()
        {
            return NtpStatus {
                synced: true,
                server: remote.to_owned(),
            };
        }
    }
    NtpStatus::default()
}

/// Parses `chronyc tracking` output into [`NtpStatus`].
pub fn parse_chronyc_tracking(output: &str) -> NtpStatus {
    let mut server = String::new();
    let mut synced = false;
    for raw_line in output.lines() {
        let Some((k, v)) = raw_line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if key == "reference id" {
            if let Some(s) = val.find('(')
                && let Some(e) = val.rfind(')')
                && e > s + 1
            {
                server = val[s + 1..e].trim().to_owned();
            }
        } else if key == "leap status" {
            synced = !val.eq_ignore_ascii_case("not synchronised")
                && !val.eq_ignore_ascii_case("not synchronized");
        }
    }
    NtpStatus { synced, server }
}

fn read_host_timezone() -> String {
    if let Ok(zone) = fs::read_to_string("/var/db/zoneinfo") {
        let trimmed = zone.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(link) = fs::read_link("/etc/localtime")
        && let Some(tz) = parse_localtime_symlink(&link.to_string_lossy())
    {
        return tz;
    }
    if let Ok(tz) = std::env::var("TZ") {
        let trimmed = tz.trim().trim_start_matches(':');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "UTC".to_owned()
}

fn read_host_local_iso8601(utc_fallback: &str) -> String {
    run_cmd_capture("date", &["+%Y-%m-%dT%H:%M:%S%z"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| normalize_iso8601_offset(&o.stdout_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| utc_fallback.to_owned())
}

fn read_host_ntp_status() -> NtpStatus {
    if command_in_path("ntpq")
        && let Ok(out) = run_cmd_capture("ntpq", &["-pn"], PROBE_TIMEOUT)
        && out.success
    {
        let st = parse_ntpq_pn(&out.stdout_string());
        if st.synced || !st.server.is_empty() {
            return st;
        }
    }
    if command_in_path("chronyc")
        && let Ok(out) = run_cmd_capture("chronyc", &["tracking"], PROBE_TIMEOUT)
        && out.success
    {
        return parse_chronyc_tracking(&out.stdout_string());
    }
    if let Ok(out) = run_cmd_capture("service", &["ntpd", "status"], PROBE_TIMEOUT)
        && out
            .stdout_string()
            .to_ascii_lowercase()
            .contains("is running")
    {
        return NtpStatus {
            synced: true,
            server: "ntpd".to_owned(),
        };
    }
    NtpStatus::default()
}

fn is_valid_host_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

fn is_valid_timezone_token(tz: &str) -> bool {
    !tz.is_empty()
        && !tz.starts_with('/')
        && !tz.contains("..")
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b':'))
}

pub(crate) fn get_clock_namespace(
    probe: &FreeBsdNamespaceProbe,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let utc = format_unix_utc(now_secs);
    let backend = "freebsd/posix-clock".to_owned();

    match path.canonical.as_str() {
        "system.clock" => {
            let local = read_host_local_iso8601(&utc);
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
        "system.clock.utc" => Ok(NamespaceReadReport {
            namespace: "system.clock.utc".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::DateTime { value: utc },
        }),
        "system.clock.local" => Ok(NamespaceReadReport {
            namespace: "system.clock.local".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::DateTime {
                value: read_host_local_iso8601(&utc),
            },
        }),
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
        "system.clock.ntp" => {
            let ntp = read_host_ntp_status();
            let mut entries = BTreeMap::new();
            entries.insert("synced".into(), json!(ntp.synced));
            entries.insert("server".into(), json!(ntp.server));
            Ok(NamespaceReadReport {
                namespace: "system.clock.ntp".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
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
            format!("clock capability `{other}` is not registered on this FreeBSD host"),
        )),
    }
}

pub(crate) fn set_clock_namespace(
    probe: &FreeBsdNamespaceProbe,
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
                    message: "missing IANA timezone for `system.clock.timezone`".into(),
                    hint: "Example: `s2 set clock.timezone America/New_York`".into(),
                })?;
            if !is_valid_timezone_token(tz) {
                return Err(S2Error::Query {
                    domain: "system.clock.timezone".into(),
                    message: format!("invalid timezone `{tz}`"),
                    hint: "Expected an IANA identifier such as `UTC` or `America/New_York`.".into(),
                });
            }
            let prev_tz = read_host_timezone();
            let native_action = format!("tzsetup {tz}");
            let backend = "freebsd/posix-clock".to_owned();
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
                        "Dry-run plan: would set FreeBSD timezone -> `{tz}` via `{native_action}` (requires elevation)"
                    ),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                });
            }

            let started = Instant::now();
            let out = run_cmd_capture("tzsetup", &[tz], CMD_TIMEOUT).map_err(S2Error::Adapter)?;
            let elapsed_ms = started.elapsed().as_millis() as u64;
            if !out.success {
                return Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run: false,
                    outcome: "failed".into(),
                    backend,
                    elevation_required: true,
                    elapsed_ms,
                    previous: Some(json!(prev_tz)),
                    current: Some(json!(read_host_timezone())),
                    message: format!("`{native_action}` failed: {}", out.stderr_string().trim()),
                    native_action: Some(native_action),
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
                message: format!("Set FreeBSD timezone -> `{tz}`"),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.clock.timezone".into()),
            })
        }
        "system.clock"
        | "system.clock.utc"
        | "system.clock.local"
        | "system.clock.ntp"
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
            format!("clock capability `{other}` is not writable on this host"),
        )),
    }
}

/// Plans or executes `system.clock.sync` via `ntpdate <server>` or `service ntpd onestart`.
pub fn run_clock_sync(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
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
    let (program, cmd_args, native_action): (&str, Vec<&str>, String) = match server {
        Some(srv) => ("ntpdate", vec![srv], format!("ntpdate {srv}")),
        None => (
            "service",
            vec!["ntpd", "onestart"],
            "service ntpd onestart".into(),
        ),
    };
    let backend = "freebsd/posix-clock".to_owned();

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
            message: format!(
                "Dry-run plan: would synchronize FreeBSD clock via `{native_action}` (requires elevation)"
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    let started = Instant::now();
    let out = run_cmd_capture(program, &cmd_args, CMD_TIMEOUT).map_err(S2Error::Adapter)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let after = read_host_ntp_status();

    if !out.success {
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "failed".into(),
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
            message: format!("`{native_action}` failed: {}", out.stderr_string().trim()),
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
        message: format!("Triggered FreeBSD NTP clock sync via `{native_action}`"),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.clock".into()),
    })
}
