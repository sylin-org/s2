//! Native `#![forbid(unsafe_code)]` FreeBSD operator lifecycle helpers for:
//! - `system.power.*` (`freebsd-version`, `sysctl hw.acpi.supported_sleep_state`, `ifconfig`, `shutdown`, `acpiconf`)
//! - `system.session.*` (`who` login sessions & `session.uptime`)
//! - `system.substrate.*` (`rc.d` `/usr/local/etc/rc.d/s2` supervisor detection & detached `service s2 restart`)
//!
//! Zero `unsafe`, zero third-party dependencies beyond workspace `serde_json` / `s2-spec` / `s2-engine`.
//! Compiles and unit-tests cleanly cross-platform on both Windows and FreeBSD.

use crate::cmd::{CMD_TIMEOUT, PROBE_TIMEOUT, run_cmd_capture};
use s2_engine::{PowerActionScheduler, S2Error};
use s2_spec::{
    NamespaceReceipt, PowerStatus, SessionEntry, SessionOverview, WolNicInfo, format_mac_address,
    parse_mac_address,
};
use serde_json::json;
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Canonical capability backend identifier for FreeBSD `system.power.*`.
pub const POWER_BACKEND: &str = "freebsd/shutdown+acpi+ifconfig";

/// Canonical capability backend identifier for FreeBSD `system.session.*`.
pub const SESSION_BACKEND: &str = "freebsd/who";

/// Canonical capability backend identifier for FreeBSD `system.substrate.*`.
pub const SUBSTRATE_BACKEND: &str = "freebsd/rc.d";

/// Path to the managed FreeBSD `rc.d` script for the S² daemon.
pub const RC_D_S2_PATH: &str = "/usr/local/etc/rc.d/s2";

// ============================================================================
// SYSTEM.POWER.* — REBOOT REQUIRED, ACPI S3, WOL NICS, POWER ACTIONS
// ============================================================================

/// Pure comparison of FreeBSD kernel version (`freebsd-version -k`) against userland
/// version (`freebsd-version -u`).
///
/// If both versions are present and differ (e.g. a kernel security patch was installed
/// by `freebsd-update install` before rebooting), returns `(true, reasons)` with both
/// exact version strings.
pub fn parse_freebsd_version_reboot(
    kernel_version: Option<&str>,
    userland_version: Option<&str>,
) -> (bool, Vec<String>) {
    let kernel = kernel_version
        .and_then(|s| s.lines().next())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let userland = userland_version
        .and_then(|s| s.lines().next())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (kernel, userland) {
        (Some(k), Some(u)) if k != u => (
            true,
            vec![format!(
                "FreeBSD kernel version ({k}) differs from userland version ({u}); reboot required"
            )],
        ),
        _ => (false, Vec::new()),
    }
}

fn read_freebsd_version_flag(flag: &str) -> Option<String> {
    run_cmd_capture("freebsd-version", &[flag], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout_string().trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Pure parser for `sysctl -n hw.acpi.supported_sleep_state` checking for ACPI `S3` sleep support.
pub fn parse_acpi_supports_s3(output: &str) -> bool {
    output
        .split_whitespace()
        .any(|tok| tok.eq_ignore_ascii_case("S3"))
}

/// Probes whether this FreeBSD host advertises ACPI S3 suspend via `sysctl -n hw.acpi.supported_sleep_state`.
pub fn probe_supports_suspend() -> bool {
    run_cmd_capture(
        "sysctl",
        &["-n", "hw.acpi.supported_sleep_state"],
        PROBE_TIMEOUT,
    )
    .ok()
    .filter(|o| o.success)
    .map(|o| parse_acpi_supports_s3(&o.stdout_string()))
    .unwrap_or(false)
}

/// Cached ACPI S3 probe for cold capability catalog generation (`namespace_capabilities`).
pub fn cached_supports_suspend() -> bool {
    static SUPPORTS_S3: OnceLock<bool> = OnceLock::new();
    *SUPPORTS_S3.get_or_init(probe_supports_suspend)
}

fn parse_angle_tokens(line: &str) -> Option<Vec<&str>> {
    let open = line.find('<')?;
    let close = line[open + 1..].find('>')?;
    Some(
        line[open + 1..open + 1 + close]
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

fn is_loopback_iface_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("lo")
        || name
            .strip_prefix("lo")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

/// Pure parser for FreeBSD `ifconfig` / `ifconfig -m` output extracting non-loopback
/// Ethernet interfaces with MAC address (`ether`), optional IPv4 `broadcast`, and
/// `WOL_MAGIC` readiness from `options=` and `capabilities=`.
pub fn parse_ifconfig_wol(output: &str) -> Vec<WolNicInfo> {
    struct IfAcc {
        name: String,
        is_loopback: bool,
        mac: Option<String>,
        ipv4_broadcast: Option<String>,
        saw_options: bool,
        options_wol_magic: bool,
        saw_capabilities: bool,
        caps_wol_magic: bool,
    }

    impl IfAcc {
        fn into_wol_info(self) -> Option<WolNicInfo> {
            if self.is_loopback {
                return None;
            }
            let mac = self.mac?;
            let (wol_capable, wol_enabled, detail) = if self.options_wol_magic {
                (
                    Some(true),
                    Some(true),
                    Some("WOL_MAGIC enabled (ifconfig options)".to_owned()),
                )
            } else if self.saw_capabilities && self.caps_wol_magic {
                (
                    Some(true),
                    Some(false),
                    Some(format!(
                        "WOL_MAGIC supported in capabilities but disabled in options (enable via `ifconfig {} wol_magic`)",
                        self.name
                    )),
                )
            } else if self.saw_capabilities {
                (
                    Some(false),
                    Some(false),
                    Some("WOL_MAGIC not advertised in interface capabilities".to_owned()),
                )
            } else if self.saw_options {
                (
                    None,
                    Some(false),
                    Some("WOL_MAGIC not enabled in ifconfig options".to_owned()),
                )
            } else {
                (None, None, None)
            };

            Some(WolNicInfo {
                interface: self.name,
                mac,
                ipv4_broadcast: self.ipv4_broadcast,
                wol_capable,
                wol_enabled,
                detail,
            })
        }
    }

    let mut out = Vec::new();
    let mut current: Option<IfAcc> = None;

    for raw_line in output.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }
        let indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if !indented {
            if let Some(prev) = current.take()
                && let Some(info) = prev.into_wol_info()
            {
                out.push(info);
            }
            let Some((raw_name, rest)) = raw_line.split_once(':') else {
                continue;
            };
            let name = raw_name.trim().to_owned();
            if name.is_empty() {
                continue;
            }
            let header_flags_loopback = parse_angle_tokens(rest)
                .is_some_and(|flags| flags.iter().any(|f| f.eq_ignore_ascii_case("LOOPBACK")));
            current = Some(IfAcc {
                is_loopback: is_loopback_iface_name(&name) || header_flags_loopback,
                name,
                mac: None,
                ipv4_broadcast: None,
                saw_options: false,
                options_wol_magic: false,
                saw_capabilities: false,
                caps_wol_magic: false,
            });
        } else if let Some(ref mut acc) = current {
            let trimmed = raw_line.trim();
            if trimmed.starts_with("options=") {
                acc.saw_options = true;
                if let Some(flags) = parse_angle_tokens(trimmed)
                    && flags.iter().any(|f| f.eq_ignore_ascii_case("WOL_MAGIC"))
                {
                    acc.options_wol_magic = true;
                }
            } else if trimmed.starts_with("capabilities=") {
                acc.saw_capabilities = true;
                if let Some(flags) = parse_angle_tokens(trimmed)
                    && flags.iter().any(|f| f.eq_ignore_ascii_case("WOL_MAGIC"))
                {
                    acc.caps_wol_magic = true;
                }
            } else if let Some(after_ether) = trimmed
                .strip_prefix("ether ")
                .or_else(|| trimmed.strip_prefix("lladdr "))
            {
                if let Some(tok) = after_ether.split_whitespace().next()
                    && let Ok(parsed) = parse_mac_address(tok)
                {
                    acc.mac = Some(format_mac_address(parsed));
                }
            } else if trimmed.starts_with("inet ") && acc.ipv4_broadcast.is_none() {
                let mut iter = trimmed.split_whitespace();
                while let Some(tok) = iter.next() {
                    if tok == "broadcast"
                        && let Some(bcast) = iter.next()
                        && bcast.parse::<Ipv4Addr>().is_ok()
                    {
                        acc.ipv4_broadcast = Some(bcast.to_owned());
                        break;
                    }
                }
            }
        }
    }

    if let Some(last) = current
        && let Some(info) = last.into_wol_info()
    {
        out.push(info);
    }

    out
}

fn read_wol_nics() -> Vec<WolNicInfo> {
    let out = run_cmd_capture("ifconfig", &["-m"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success && !o.stdout.is_empty())
        .or_else(|| {
            run_cmd_capture("ifconfig", &[], PROBE_TIMEOUT)
                .ok()
                .filter(|o| o.success && !o.stdout.is_empty())
        });
    match out {
        Some(o) => parse_ifconfig_wol(&o.stdout_string()),
        None => Vec::new(),
    }
}

/// Reads FreeBSD host power status: reboot-required diagnostics (`freebsd-version -k` vs `-u`),
/// ACPI S3 suspend readiness, Wake-on-LAN NIC inventory (`ifconfig`), and any pending scheduled action.
pub fn read_power_status(scheduler: &PowerActionScheduler) -> PowerStatus {
    let kernel_ver = read_freebsd_version_flag("-k");
    let userland_ver = read_freebsd_version_flag("-u");
    let (reboot_required, reboot_reasons) =
        parse_freebsd_version_reboot(kernel_ver.as_deref(), userland_ver.as_deref());
    let supports_suspend = probe_supports_suspend();
    let wol_nics = read_wol_nics();
    let pending_action = scheduler.pending();

    PowerStatus {
        reboot_required,
        reboot_reasons,
        supports_suspend,
        wol_nics,
        pending_action,
    }
}

/// Plans (`dry_run = true`) or schedules a FreeBSD host power action (`reboot`, `shutdown`,
/// `suspend`, or `cancel`) with upfront elevation checks and receipt-safe handoff via
/// [`PowerActionScheduler`].
pub fn execute_power_action(
    elevated: bool,
    scheduler: &PowerActionScheduler,
    action: &str,
    delay_secs: u64,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let norm = action.trim().to_ascii_lowercase();
    match norm.as_str() {
        "reboot" | "shutdown" | "suspend" => {
            let (program, args, native_action, label) = match norm.as_str() {
                "reboot" => ("shutdown", &["-r", "now"][..], "shutdown -r now", "reboot"),
                "shutdown" => (
                    "shutdown",
                    &["-p", "now"][..],
                    "shutdown -p now",
                    "shutdown",
                ),
                "suspend" => (
                    "acpiconf",
                    &["-s", "3"][..],
                    "acpiconf -s 3",
                    "ACPI S3 suspend",
                ),
                _ => unreachable!(),
            };
            let namespace = format!("system.power.{norm}");

            if dry_run {
                return Ok(NamespaceReceipt {
                    namespace,
                    verb: "run".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: scheduler
                        .pending()
                        .as_ref()
                        .and_then(|p| serde_json::to_value(p).ok()),
                    current: Some(json!({
                        "action": norm,
                        "delay_secs": delay_secs,
                        "native_action": native_action,
                    })),
                    message: format!(
                        "Dry-run plan: would schedule FreeBSD {label} in {delay_secs}s via `{native_action}` (requires elevation; cancelable via `s2 run power.cancel`)."
                    ),
                    native_action: Some(native_action.to_owned()),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            if !elevated {
                return Ok(NamespaceReceipt {
                    namespace,
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "elevation_required".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: None,
                    current: None,
                    message: format!(
                        "Elevation required: run as root or via sudo/doas to execute `{native_action}`."
                    ),
                    native_action: Some(native_action.to_owned()),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            let prev = scheduler
                .pending()
                .as_ref()
                .and_then(|p| serde_json::to_value(p).ok());
            let scheduled = scheduler.schedule(norm.clone(), delay_secs, native_action, move || {
                let _ = run_cmd_capture(program, args, CMD_TIMEOUT);
            });

            Ok(NamespaceReceipt {
                namespace,
                verb: "run".into(),
                dry_run: false,
                outcome: "applied".into(),
                backend: POWER_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: 0,
                previous: prev,
                current: serde_json::to_value(&scheduled).ok(),
                message: format!(
                    "Scheduled FreeBSD {label} in {delay_secs}s via `{native_action}` (cancelable via `s2 run power.cancel`)."
                ),
                native_action: Some(native_action.to_owned()),
                inspect_cmd: Some("s2 get power".into()),
            })
        }
        "cancel" => {
            let native_action = "cancel scheduled S² power action".to_owned();
            if dry_run {
                let pending = scheduler.pending();
                let message = match &pending {
                    Some(p) => format!(
                        "Dry-run plan: would cancel pending `{}` power action (`{}`).",
                        p.action, p.native_action
                    ),
                    None => "Dry-run plan: no pending power action is currently scheduled.".into(),
                };
                return Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: pending.as_ref().and_then(|p| serde_json::to_value(p).ok()),
                    current: Some(json!(null)),
                    message,
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            if !elevated {
                return Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "elevation_required".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: scheduler
                        .pending()
                        .as_ref()
                        .and_then(|p| serde_json::to_value(p).ok()),
                    current: None,
                    message:
                        "Elevation required: run as root or via sudo/doas to cancel a scheduled power action."
                            .into(),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            match scheduler.cancel() {
                Some(prev) => Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "applied".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: serde_json::to_value(&prev).ok(),
                    current: Some(json!(null)),
                    message: format!(
                        "Cancelled pending `{}` power action (`{}`).",
                        prev.action, prev.native_action
                    ),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                }),
                None => Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "no_op".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: None,
                    current: Some(json!(null)),
                    message: "No pending power action is currently scheduled.".into(),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                }),
            }
        }
        other => Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.power.{other}"),
            host: "freebsd".into(),
            reason: format!("unsupported FreeBSD power action `{other}`"),
            siblings: vec![
                "system.power.reboot".into(),
                "system.power.shutdown".into(),
                "system.power.suspend".into(),
                "system.power.cancel".into(),
            ],
        }),
    }
}

// ============================================================================
// SYSTEM.SESSION.* — FREEBSD `who` LOGIN SESSIONS & SESSION UPTIME
// ============================================================================

fn parse_month_abbrev(raw: &str) -> Option<u32> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

/// Converts a Gregorian civil date (`year`, `month` 1..=12, `day` 1..=31) to signed days
/// since Unix epoch `1970-01-01` (Howard Hinnant's civil calendar algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Converts signed days since Unix epoch `1970-01-01` back to Gregorian `(year, month, day)`.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

/// Parses a POSIX `date +%z` timezone offset (e.g. `-0500`, `+0000`, `+05:30`) into signed seconds.
pub fn parse_tz_offset_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 5 {
        return None;
    }
    let sign: i64 = match s.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let rest = &s[1..];
    let (h_str, m_str) = if let Some((h, m)) = rest.split_once(':') {
        (h, m)
    } else if rest.len() >= 4 {
        (&rest[..2], &rest[2..4])
    } else {
        return None;
    };
    let hours: i64 = h_str.parse().ok()?;
    let mins: i64 = m_str.parse().ok()?;
    if !(0..=23).contains(&hours) || !(0..=59).contains(&mins) {
        return None;
    }
    Some(sign * (hours * 3600 + mins * 60))
}

fn read_local_tz_offset_secs() -> i64 {
    run_cmd_capture("date", &["+%z"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .and_then(|o| parse_tz_offset_secs(&o.stdout_string()))
        .unwrap_or(0)
}

fn parse_who_timestamp(
    month_tok: &str,
    day_tok: &str,
    time_or_year_tok: &str,
    now_epoch_secs: u64,
    utc_offset_secs: i64,
) -> Option<(u64, u64)> {
    let month = parse_month_abbrev(month_tok)?;
    let day: u32 = day_tok.parse().ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }

    let now_local_secs = (now_epoch_secs as i64).saturating_add(utc_offset_secs);
    let (now_year, _, _) = civil_from_days(now_local_secs.div_euclid(86_400));

    let local_started_secs = if let Some((h_str, m_str)) = time_or_year_tok.split_once(':') {
        let hour: i64 = h_str.parse().ok()?;
        let min: i64 = m_str.parse().ok()?;
        if !(0..=23).contains(&hour) || !(0..=59).contains(&min) {
            return None;
        }
        let mut candidate = days_from_civil(now_year, month, day) * 86_400 + hour * 3600 + min * 60;
        // Handle year rollover (e.g. login on Dec 31 observed on Jan 1).
        if candidate > now_local_secs + 300 {
            candidate =
                days_from_civil(now_year - 1, month, day) * 86_400 + hour * 3600 + min * 60;
        }
        candidate
    } else if time_or_year_tok.len() == 4
        && let Ok(year) = time_or_year_tok.parse::<i64>()
    {
        days_from_civil(year, month, day) * 86_400
    } else {
        return None;
    };

    let started_utc = (local_started_secs - utc_offset_secs).max(0) as u64;
    let uptime_secs = now_epoch_secs.saturating_sub(started_utc);
    Some((started_utc.saturating_mul(1000), uptime_secs))
}

/// Pure parser for FreeBSD `who` output (e.g. `test pts/0 Dec 22 08:10 (192.168.1.137)`).
///
/// Computes active sessions, primary user, and `session.uptime` relative to `now_epoch_secs`
/// and local timezone `utc_offset_secs`. Honestly reports `active_count: 0`, `uptime_secs: None`,
/// and `lock_supported: false` when no users are logged in.
pub fn parse_who_sessions(
    output: &str,
    now_epoch_secs: u64,
    utc_offset_secs: i64,
) -> SessionOverview {
    let mut sessions = Vec::new();

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 5 {
            continue;
        }

        let user = tokens[0];
        let tty = tokens[1];
        let month_tok = tokens[2];
        let day_tok = tokens[3];
        let time_tok = tokens[4];

        let host_paren = tokens.get(5).copied().and_then(|tok| {
            tok.strip_prefix('(')
                .and_then(|s| s.strip_suffix(')'))
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

        let (remote, session_type) = match host_paren {
            Some(host) if host.starts_with(':') => (false, "x11".to_owned()),
            Some(_) => (true, "remote".to_owned()),
            None => (false, "tty".to_owned()),
        };

        let seat = if !remote && tty.starts_with("ttyv") {
            Some("seat0".to_owned())
        } else {
            None
        };

        let (started_at_ms, uptime_secs) =
            match parse_who_timestamp(month_tok, day_tok, time_tok, now_epoch_secs, utc_offset_secs)
            {
                Some((ms, up)) => (Some(ms), up),
                None => (None, 0),
            };

        sessions.push(SessionEntry {
            id: tty.to_owned(),
            user: user.to_owned(),
            session_type,
            seat,
            tty: Some(tty.to_owned()),
            state: "active".to_owned(),
            uptime_secs,
            started_at_ms,
            locked: None,
            remote,
        });
    }

    if sessions.is_empty() {
        return SessionOverview {
            active_count: 0,
            primary_user: None,
            uptime_secs: None,
            started_at_ms: None,
            locked: None,
            lock_supported: false,
            sessions: Vec::new(),
        };
    }

    // Prefer a local interactive session if present; otherwise choose the longest-running session.
    let primary = sessions
        .iter()
        .filter(|s| !s.remote)
        .max_by_key(|s| s.uptime_secs)
        .or_else(|| sessions.iter().max_by_key(|s| s.uptime_secs))
        .expect("sessions is non-empty");

    SessionOverview {
        active_count: sessions.len(),
        primary_user: Some(primary.user.clone()),
        uptime_secs: Some(primary.uptime_secs),
        started_at_ms: primary.started_at_ms,
        locked: None,
        lock_supported: false,
        sessions,
    }
}

/// Reads active FreeBSD login sessions via `who` and computes `session.uptime`.
pub fn read_session_overview() -> SessionOverview {
    let now_epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out = run_cmd_capture("who", &[], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success);
    let Some(output) = out else {
        return SessionOverview {
            active_count: 0,
            primary_user: None,
            uptime_secs: None,
            started_at_ms: None,
            locked: None,
            lock_supported: false,
            sessions: Vec::new(),
        };
    };
    let text = output.stdout_string();
    if text.trim().is_empty() {
        return SessionOverview {
            active_count: 0,
            primary_user: None,
            uptime_secs: None,
            started_at_ms: None,
            locked: None,
            lock_supported: false,
            sessions: Vec::new(),
        };
    }
    let utc_offset = read_local_tz_offset_secs();
    parse_who_sessions(&text, now_epoch_secs, utc_offset)
}

// ============================================================================
// SYSTEM.SUBSTRATE.* — FREEBSD `rc.d` SUPERVISOR & DETACHED RESTART
// ============================================================================

/// Detects whether S² is supervised by FreeBSD `rc.d` (`/usr/local/etc/rc.d/s2`).
pub fn detect_substrate_supervisor() -> (String, bool) {
    detect_substrate_supervisor_at(Path::new(RC_D_S2_PATH))
}

fn detect_substrate_supervisor_at(rc_script: &Path) -> (String, bool) {
    if rc_script.is_file() {
        ("rc.d (s2)".to_owned(), true)
    } else {
        ("foreground".to_owned(), false)
    }
}

/// Plans (`dry_run = true`) or spawns a detached 500ms-delayed `service s2 restart`
/// when `/usr/local/etc/rc.d/s2` is installed.
pub fn execute_substrate_restart(
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let rc_present = Path::new(RC_D_S2_PATH).is_file();
    execute_substrate_restart_with_rc(rc_present, elevated, dry_run)
}

/// Testable core for FreeBSD `system.substrate.restart`.
pub fn execute_substrate_restart_with_rc(
    rc_script_present: bool,
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if !rc_script_present {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: "freebsd".into(),
            reason: format!(
                "S² is running in foreground mode without a managed FreeBSD rc.d service (`{RC_D_S2_PATH}` not found)"
            ),
            siblings: vec![
                "system.substrate".into(),
                "system.substrate.uptime".into(),
            ],
        });
    }

    let native_action = "service s2 restart".to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: SUBSTRATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({
                "supervisor": "rc.d (s2)",
                "delay_ms": 500,
            })),
            message:
                "Dry-run plan: would restart S² substrate via `rc.d (s2)` (`service s2 restart`, 500ms handoff delay; requires elevation)."
                    .into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get substrate".into()),
        });
    }

    if !elevated {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "elevation_required".into(),
            backend: SUBSTRATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: None,
            message:
                "Elevation required: run as root or via sudo/doas to execute `service s2 restart`."
                    .into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get substrate".into()),
        });
    }

    let _ = std::thread::Builder::new()
        .name("s2-substrate-restart".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            let _ = Command::new("service")
                .args(["s2", "restart"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        });

    Ok(NamespaceReceipt {
        namespace: "system.substrate.restart".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: SUBSTRATE_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: 0,
        previous: None,
        current: Some(json!({
            "supervisor": "rc.d (s2)",
            "delay_ms": 500,
        })),
        message: "Scheduled S² substrate restart via `rc.d (s2)` in 500ms (`service s2 restart`)."
            .into(),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get substrate".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let (req_missing, reasons_missing) =
            parse_freebsd_version_reboot(Some("14.2-RELEASE"), None);
        assert!(!req_missing);
        assert!(reasons_missing.is_empty());

        assert!(parse_acpi_supports_s3("S3 S4 S5\n"));
        assert!(parse_acpi_supports_s3("S1 s3 S5"));
        assert!(!parse_acpi_supports_s3("S4 S5\n"));
        assert!(!parse_acpi_supports_s3("NONE"));
    }

    #[test]
    fn parses_freebsd_who_sessions_and_handles_empty_host_honestly() {
        // 2026-12-22 10:10:00 UTC
        let now_utc = (days_from_civil(2026, 12, 22) * 86_400 + 10 * 3600 + 10 * 60) as u64;

        let empty = parse_who_sessions("", now_utc, 0);
        assert_eq!(empty.active_count, 0);
        assert_eq!(empty.primary_user, None);
        assert_eq!(empty.uptime_secs, None);
        assert_eq!(empty.started_at_ms, None);
        assert!(!empty.lock_supported);
        assert!(empty.sessions.is_empty());

        let who_out = "\
test     pts/0        Dec 22 08:10 (192.168.1.137)
root     ttyv0        Dec 22 09:40
";
        let overview = parse_who_sessions(who_out, now_utc, 0);
        assert_eq!(overview.active_count, 2);
        assert!(!overview.lock_supported);
        assert_eq!(overview.locked, None);
        // Prefers local console session (`root` on `ttyv0`, 30m uptime = 1800s) over remote `pts/0` (2h = 7200s)
        assert_eq!(overview.primary_user.as_deref(), Some("root"));
        assert_eq!(overview.uptime_secs, Some(1_800));

        let remote_sess = overview.sessions.iter().find(|s| s.id == "pts/0").unwrap();
        assert_eq!(remote_sess.user, "test");
        assert!(remote_sess.remote);
        assert_eq!(remote_sess.session_type, "remote");
        assert_eq!(remote_sess.uptime_secs, 7_200);
        assert_eq!(remote_sess.started_at_ms, Some((now_utc - 7_200) * 1000));

        let local_sess = overview.sessions.iter().find(|s| s.id == "ttyv0").unwrap();
        assert_eq!(local_sess.user, "root");
        assert!(!local_sess.remote);
        assert_eq!(local_sess.session_type, "tty");
        assert_eq!(local_sess.seat.as_deref(), Some("seat0"));
        assert_eq!(local_sess.uptime_secs, 1_800);

        // Year rollover: login on Dec 31 23:30 observed on Jan 1 00:30 UTC -> 3600s uptime
        let jan1_utc = (days_from_civil(2027, 1, 1) * 86_400 + 30 * 60) as u64;
        let rollover =
            parse_who_sessions("ops pts/0 Dec 31 23:30 (192.168.1.50)\n", jan1_utc, 0);
        assert_eq!(rollover.active_count, 1);
        assert_eq!(rollover.primary_user.as_deref(), Some("ops"));
        assert_eq!(rollover.uptime_secs, Some(3_600));

        // Timezone offset helper
        assert_eq!(parse_tz_offset_secs("-0500"), Some(-18_000));
        assert_eq!(parse_tz_offset_secs("+0530"), Some(19_800));
        assert_eq!(parse_tz_offset_secs("+0000"), Some(0));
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
}
