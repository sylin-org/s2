use crate::cmd::{PROBE_TIMEOUT, run_cmd_capture};
use s2_spec::{SessionEntry, SessionOverview};
use std::time::{SystemTime, UNIX_EPOCH};

/// Canonical capability backend identifier for FreeBSD `system.session.*`.
pub const SESSION_BACKEND: &str = "freebsd/who";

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
            candidate = days_from_civil(now_year - 1, month, day) * 86_400 + hour * 3600 + min * 60;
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

        let (started_at_ms, uptime_secs) = match parse_who_timestamp(
            month_tok,
            day_tok,
            time_tok,
            now_epoch_secs,
            utc_offset_secs,
        ) {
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
    let rollover = parse_who_sessions("ops pts/0 Dec 31 23:30 (192.168.1.50)\n", jan1_utc, 0);
    assert_eq!(rollover.active_count, 1);
    assert_eq!(rollover.primary_user.as_deref(), Some("ops"));
    assert_eq!(rollover.uptime_secs, Some(3_600));

    // Timezone offset helper
    assert_eq!(parse_tz_offset_secs("-0500"), Some(-18_000));
    assert_eq!(parse_tz_offset_secs("+0530"), Some(19_800));
    assert_eq!(parse_tz_offset_secs("+0000"), Some(0));
}
