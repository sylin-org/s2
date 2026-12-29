use crate::identity::InitSystem;
use s2_engine::S2Error;
use s2_spec::{NamespaceReceipt, SessionEntry, SessionOverview};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use crate::command::{
    CMD_TIMEOUT, IP_ADDR_TIMEOUT, PROBE_CMD_TIMEOUT, command_in_path, run_cmd_capture,
    run_cmd_capture_bounded_with_env,
};
#[cfg(unix)]
use std::time::Instant;

#[cfg(unix)]
const MAX_CMD_BYTES: usize = 512 * 1024;
#[cfg(unix)]
const MAX_LOGINCTL_SESSIONS: usize = 64;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn has_logind(init: InitSystem) -> bool {
    init == InitSystem::Systemd || crate::command::command_in_path("loginctl")
}

/// Canonical backend identifier for `system.session.*` on Linux.
pub fn session_backend_for(init: InitSystem) -> &'static str {
    if has_logind(init) {
        return "linux/loginctl";
    }
    match init {
        InitSystem::Systemd => "linux/loginctl",
        InitSystem::OpenRc
        | InitSystem::Runit
        | InitSystem::Shepherd
        | InitSystem::S6
        | InitSystem::Unknown => "linux/utmp-who",
    }
}

/// Howard Hinnant's `days_from_civil` (inverse of `format_unix_utc`, zero external crates).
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

/// Extracts `(year, month, day)` in UTC from Unix epoch seconds.
fn civil_from_unix_secs(secs: i64) -> (i64, u32, u32) {
    let days = secs.div_euclid(86_400);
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
    (year, m as u32, d as u32)
}

fn parse_tz_offset_secs(tz: &str) -> i64 {
    let t = tz.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("UTC") || t.eq_ignore_ascii_case("GMT") || t == "Z" {
        return 0;
    }
    let b = t.as_bytes();
    if (b[0] == b'+' || b[0] == b'-') && (b.len() == 5 || b.len() == 6) {
        let sign = if b[0] == b'-' { -1i64 } else { 1i64 };
        let clean = t[1..].replace(':', "");
        if clean.len() == 4
            && let (Ok(hh), Ok(mm)) = (clean[0..2].parse::<i64>(), clean[2..4].parse::<i64>())
        {
            return sign * (hh * 3_600 + mm * 60);
        }
    }
    match t.to_ascii_uppercase().as_str() {
        "EST" => -5 * 3_600,
        "EDT" => -4 * 3_600,
        "CST" => -6 * 3_600,
        "CDT" => -5 * 3_600,
        "MST" => -7 * 3_600,
        "MDT" => -6 * 3_600,
        "PST" => -8 * 3_600,
        "PDT" => -7 * 3_600,
        "CET" => 3_600,
        "CEST" => 2 * 3_600,
        "BST" => 3_600,
        "JST" => 9 * 3_600,
        _ => 0,
    }
}

fn parse_iso_date_hms(date_str: &str, time_str: &str, tz: Option<&str>) -> Option<u64> {
    let mut dp = date_str.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: u32 = dp.next()?.parse().ok()?;
    let day: u32 = dp.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut tp = time_str.split(':');
    let hour: i64 = tp.next()?.parse().ok()?;
    let min: i64 = tp.next()?.parse().ok()?;
    let sec: i64 = tp
        .next()
        .and_then(|s| s.split('.').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let offset = tz.map(parse_tz_offset_secs).unwrap_or(0);
    let unix_secs = days * 86_400 + hour * 3_600 + min * 60 + sec - offset;
    if unix_secs < 0 {
        None
    } else {
        Some((unix_secs as u64).saturating_mul(1_000))
    }
}

/// Parses systemd `loginctl show-session` `Timestamp=` strings into Unix epoch milliseconds.
///
/// Supports `Mon 2026-04-20 09:15:30 UTC`, `2026-04-20 09:15:30 +0200`, `@1776676530`,
/// and raw Unix microseconds/seconds.
pub fn parse_systemd_timestamp_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("n/a") || trimmed == "0" {
        return None;
    }
    if let Some(at_rest) = trimmed.strip_prefix('@') {
        let secs: u64 = at_rest.split('.').next()?.parse().ok()?;
        return Some(secs.saturating_mul(1_000));
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let n: u64 = trimmed.parse().ok()?;
        return if n >= 100_000_000_000_000 {
            Some(n / 1_000) // microseconds -> ms
        } else if n >= 100_000_000_000 {
            Some(n) // already ms
        } else {
            Some(n.saturating_mul(1_000)) // seconds -> ms
        };
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    // Skip optional leading weekday like "Mon" / "Tue"
    let start = if tokens.first().is_some_and(|t| !t.contains('-')) {
        1
    } else {
        0
    };
    let date_tok = tokens.get(start)?;
    let time_tok = tokens.get(start + 1)?;
    let tz_tok = tokens.get(start + 2).copied();
    parse_iso_date_hms(date_tok, time_tok, tz_tok)
}

fn parse_yes_no(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Parses `loginctl list-sessions --no-legend` output into session IDs.
pub fn parse_loginctl_list_sessions(output: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(first) = trimmed.split_whitespace().next() else {
            continue;
        };
        if first.eq_ignore_ascii_case("SESSION") {
            continue;
        }
        ids.push(first.to_owned());
    }
    ids
}

/// Parses `loginctl show-session <id> -p Name -p Type -p Seat -p TTY -p State -p Timestamp -p LockedHint -p Remote`
/// output into a typed [`SessionEntry`].
pub fn parse_loginctl_show_session(
    session_id: &str,
    output: &str,
    now_ms: u64,
) -> Option<SessionEntry> {
    let mut kv = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            kv.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    let user = kv.get("Name").filter(|s| !s.is_empty())?.clone();
    let session_type = kv
        .get("Type")
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "unspecified".into());
    let seat = kv.get("Seat").filter(|s| !s.is_empty()).cloned();
    let tty = kv.get("TTY").filter(|s| !s.is_empty()).cloned();
    let state = kv
        .get("State")
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "active".into());
    let started_at_ms = kv
        .get("Timestamp")
        .and_then(|raw| parse_systemd_timestamp_ms(raw));
    let uptime_secs = started_at_ms
        .map(|start| now_ms.saturating_sub(start) / 1_000)
        .unwrap_or(0);
    let locked = kv.get("LockedHint").and_then(|v| parse_yes_no(v));
    let remote = kv
        .get("Remote")
        .and_then(|v| parse_yes_no(v))
        .unwrap_or(false);

    Some(SessionEntry {
        id: session_id.to_owned(),
        user,
        session_type,
        seat,
        tty,
        state,
        uptime_secs,
        started_at_ms,
        locked,
        remote,
    })
}

fn month_abbrev_to_num(m: &str) -> Option<u32> {
    match m.to_ascii_lowercase().as_str() {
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

/// Parses `who -u` (GNU coreutils) or `who` (BusyBox/Alpine/Void) output into [`SessionEntry`] rows.
pub fn parse_who_u(output: &str, now_ms: u64) -> Vec<SessionEntry> {
    let (cur_year, _, _) = civil_from_unix_secs((now_ms / 1_000) as i64);
    let mut entries = Vec::new();

    for (idx, line) in output.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 4 {
            continue;
        }
        let user = tokens[0].to_owned();
        let tty = tokens[1].to_owned();

        // Detect trailing `(...)` host field if present.
        let host_hint = tokens
            .last()
            .filter(|t| t.starts_with('(') && t.ends_with(')'))
            .map(|t| &t[1..t.len() - 1]);
        let remote = host_hint.is_some_and(|h| !h.is_empty() && !h.starts_with(':'));

        let session_type = if tty.starts_with(':') || host_hint.is_some_and(|h| h.starts_with(':'))
        {
            "x11".to_owned()
        } else if remote {
            "ssh".to_owned()
        } else {
            "tty".to_owned()
        };

        // Parse timestamp: either `YYYY-MM-DD HH:MM` (tokens[2], tokens[3]) or `Mon DD HH:MM` (tokens[2..5]).
        let started_at_ms = if tokens[2].contains('-') {
            parse_iso_date_hms(tokens[2], tokens[3], None)
        } else if let (Some(month), Some(day_tok), Some(time_tok)) =
            (month_abbrev_to_num(tokens[2]), tokens.get(3), tokens.get(4))
        {
            day_tok.parse::<u32>().ok().and_then(|day| {
                let mut ts = parse_iso_date_hms(
                    &format!("{cur_year:04}-{month:02}-{day:02}"),
                    time_tok,
                    None,
                )?;
                // Handle Dec -> Jan rollover when login occurred in previous calendar year.
                if ts > now_ms.saturating_add(86_400_000) {
                    ts = parse_iso_date_hms(
                        &format!("{:04}-{month:02}-{day:02}", cur_year - 1),
                        time_tok,
                        None,
                    )?;
                }
                Some(ts)
            })
        } else {
            None
        };

        let uptime_secs = started_at_ms
            .map(|start| now_ms.saturating_sub(start) / 1_000)
            .unwrap_or(0);

        let safe_tty = tty.replace(['/', ':'], "_");
        entries.push(SessionEntry {
            id: format!("who-{safe_tty}-{}", idx + 1),
            user,
            session_type,
            seat: None,
            tty: Some(tty),
            state: "active".into(),
            uptime_secs,
            started_at_ms,
            locked: None,
            remote,
        });
    }

    entries
}

/// Returns `true` when `entry` represents an active graphical (`wayland` or `x11`) session.
pub fn is_active_graphical_session(entry: &SessionEntry) -> bool {
    matches!(entry.session_type.as_str(), "wayland" | "x11") && entry.state == "active"
}

/// Aggregates parsed [`SessionEntry`] rows into a [`SessionOverview`], distinguishing
/// `session.uptime` from kernel uptime and returning `active_count: 0, uptime_secs: None`
/// honestly when no interactive sessions are logged in.
pub fn build_session_overview(
    init: InitSystem,
    raw_sessions: Vec<SessionEntry>,
) -> SessionOverview {
    let sessions: Vec<SessionEntry> = raw_sessions
        .into_iter()
        .filter(|s| matches!(s.state.as_str(), "active" | "online"))
        .collect();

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

    let lock_supported =
        init == InitSystem::Systemd && sessions.iter().any(is_active_graphical_session);

    // Choose primary interactive session:
    // 0: active graphical (wayland/x11), 1: active local non-remote TTY, 2: any active/online session.
    // Within the same tier, prefer the earliest started session (longest session uptime).
    let primary = sessions.iter().min_by_key(|s| {
        let tier: u8 = if is_active_graphical_session(s) {
            0
        } else if !s.remote && s.state == "active" {
            1
        } else {
            2
        };
        let started_order = s.started_at_ms.unwrap_or(u64::MAX);
        (tier, started_order, std::cmp::Reverse(s.uptime_secs))
    });

    let (primary_user, uptime_secs, started_at_ms, locked) = match primary {
        Some(p) => (
            Some(p.user.clone()),
            Some(p.uptime_secs),
            p.started_at_ms,
            p.locked,
        ),
        None => (None, None, None, None),
    };

    SessionOverview {
        active_count: sessions.len(),
        primary_user,
        uptime_secs,
        started_at_ms,
        locked,
        lock_supported,
        sessions,
    }
}

/// Reads active interactive sessions on Linux via `loginctl` (logind or elogind) or `who -u` (non-systemd fallback).
pub fn read_session_overview(init: InitSystem) -> SessionOverview {
    #[cfg(unix)]
    {
        let now_ms = now_epoch_ms();
        let utc_env = [("TZ", "UTC"), ("LC_ALL", "C")];

        if command_in_path("loginctl")
            && let Ok(list_out) = run_cmd_capture_bounded_with_env(
                "loginctl",
                &["list-sessions", "--no-legend"],
                &utc_env,
                IP_ADDR_TIMEOUT,
                MAX_CMD_BYTES,
            )
            && list_out.success
        {
            let ids = parse_loginctl_list_sessions(&String::from_utf8_lossy(&list_out.stdout));
            let mut entries = Vec::with_capacity(ids.len().min(MAX_LOGINCTL_SESSIONS));
            for id in ids.into_iter().take(MAX_LOGINCTL_SESSIONS) {
                if let Ok(show_out) = run_cmd_capture_bounded_with_env(
                    "loginctl",
                    &[
                        "show-session",
                        &id,
                        "-p",
                        "Name",
                        "-p",
                        "Type",
                        "-p",
                        "Seat",
                        "-p",
                        "TTY",
                        "-p",
                        "State",
                        "-p",
                        "Timestamp",
                        "-p",
                        "LockedHint",
                        "-p",
                        "Remote",
                    ],
                    &utc_env,
                    PROBE_CMD_TIMEOUT,
                    MAX_CMD_BYTES,
                ) && show_out.success
                    && let Some(entry) = parse_loginctl_show_session(
                        &id,
                        &String::from_utf8_lossy(&show_out.stdout),
                        now_ms,
                    )
                {
                    entries.push(entry);
                }
            }
            let mut overview = build_session_overview(init, entries);
            overview.lock_supported = overview.sessions.iter().any(is_active_graphical_session);
            return overview;
        }

        if command_in_path("who") {
            let who_out = run_cmd_capture_bounded_with_env(
                "who",
                &["-u"],
                &utc_env,
                IP_ADDR_TIMEOUT,
                MAX_CMD_BYTES,
            )
            .ok()
            .filter(|o| o.success)
            .or_else(|| {
                run_cmd_capture_bounded_with_env(
                    "who",
                    &[],
                    &utc_env,
                    IP_ADDR_TIMEOUT,
                    MAX_CMD_BYTES,
                )
                .ok()
                .filter(|o| o.success)
            });

            if let Some(out) = who_out {
                let entries = parse_who_u(&String::from_utf8_lossy(&out.stdout), now_ms);
                return build_session_overview(init, entries);
            }
        }

        SessionOverview::default()
    }
    #[cfg(not(unix))]
    {
        let _ = init;
        let _ = now_epoch_ms();
        SessionOverview::default()
    }
}

/// Pure/injectable implementation of `system.session.lock` for deterministic testing and live execution.
pub fn execute_session_lock_with_overview(
    init: InitSystem,
    overview: &SessionOverview,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if !has_logind(init) || !overview.lock_supported {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: "linux".into(),
            reason: "interactive session locking requires logind or elogind (`loginctl`) on Linux"
                .into(),
            siblings: vec!["system.session".into()],
        });
    }

    let Some(target) = overview
        .sessions
        .iter()
        .find(|s| is_active_graphical_session(s))
    else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: "linux".into(),
            reason: "no active graphical (Wayland/X11) session found to lock on this host".into(),
            siblings: vec!["system.session".into()],
        });
    };

    let native_action = format!("loginctl lock-session {}", target.id);
    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: "linux/loginctl".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: target.locked.map(|v| json!(v)),
            current: Some(json!(true)),
            message: format!(
                "[dry-run] Would lock active {} session `{}` for `{}` via `{native_action}`.",
                target.session_type, target.id, target.user
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get session".into()),
        });
    }

    #[cfg(unix)]
    {
        let started = Instant::now();
        let out = run_cmd_capture("loginctl", &["lock-session", &target.id], CMD_TIMEOUT)
            .map_err(S2Error::Adapter)?;
        if !out.success {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(S2Error::Adapter(format!(
                "`{native_action}` failed: {stderr}"
            )));
        }
        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: "linux/loginctl".into(),
            elevation_required: false,
            elapsed_ms,
            previous: target.locked.map(|v| json!(v)),
            current: Some(json!(true)),
            message: format!(
                "Locked active {} session `{}` for `{}`.",
                target.session_type, target.id, target.user
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get session".into()),
        })
    }
    #[cfg(not(unix))]
    {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: "linux".into(),
            reason: "`loginctl lock-session` is only available on Linux hosts".into(),
            siblings: vec!["system.session".into()],
        })
    }
}

/// Locks the active graphical Linux session via `loginctl lock-session <id>` via logind or elogind.
pub fn execute_session_lock(init: InitSystem, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let overview = read_session_overview(init);
    execute_session_lock_with_overview(init, &overview, dry_run)
}

#[cfg(test)]
mod tests;
