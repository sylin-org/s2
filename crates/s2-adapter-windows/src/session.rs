use crate::{HOST_LABEL, elapsed_ms};
use s2_engine::S2Error;
use s2_spec::{NamespaceReceipt, SessionEntry, SessionOverview};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const SESSION_BACKEND: &str = "windows/win32-wts";

/// 100-nanosecond intervals between Windows FILETIME epoch (`1601-01-01T00:00:00Z`)
/// and Unix epoch (`1970-01-01T00:00:00Z`).
const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
const FILETIME_TICKS_PER_MS: u64 = 10_000;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// Converts a 64-bit Windows `FILETIME` (100ns ticks since `1601-01-01T00:00:00Z`)
/// into Unix epoch milliseconds (`1970-01-01T00:00:00Z`).
///
/// Returns `None` for zero, negative, or pre-1970 timestamps.
pub(crate) fn filetime_to_unix_ms(filetime_100ns: i64) -> Option<u64> {
    if filetime_100ns <= 0 {
        return None;
    }
    let ticks = u64::try_from(filetime_100ns).ok()?;
    let unix_ticks = ticks.checked_sub(FILETIME_UNIX_EPOCH_TICKS)?;
    Some(unix_ticks / FILETIME_TICKS_PER_MS)
}

/// Reads active Windows interactive and remote user sessions via WTS APIs,
/// computing exact `session.uptime` from each session's `LogonTime` FILETIME.
pub fn read_session_overview() -> SessionOverview {
    let now_ms = now_epoch_ms();
    let raw_sessions = crate::console::enumerate_wts_sessions();
    let mut sessions = Vec::with_capacity(raw_sessions.len());

    for raw in raw_sessions {
        let user = raw.user.trim().to_owned();
        if user.is_empty() {
            continue;
        }
        let started_at_ms = raw.logon_filetime.and_then(filetime_to_unix_ms);
        let uptime_secs = started_at_ms
            .map(|start| now_ms.saturating_sub(start) / 1000)
            .unwrap_or(0);

        let (session_type, remote, seat) = match raw.client_protocol_type {
            0 => ("console".to_owned(), false, Some("console".to_owned())),
            1 => ("ica".to_owned(), true, None),
            2 => ("rdp".to_owned(), true, None),
            _ => ("remote".to_owned(), true, None),
        };

        let tty = if raw.win_station_name.trim().is_empty() {
            None
        } else {
            Some(raw.win_station_name)
        };

        sessions.push(SessionEntry {
            id: raw.session_id.to_string(),
            user,
            session_type,
            seat,
            tty,
            state: raw.state,
            uptime_secs,
            started_at_ms,
            locked: None,
            remote,
        });
    }

    let active_count = sessions.iter().filter(|s| s.state == "active").count();

    // Prefer the active local console session, then any active session, then any connected session.
    let primary = sessions
        .iter()
        .find(|s| s.state == "active" && !s.remote)
        .or_else(|| sessions.iter().find(|s| s.state == "active"))
        .or_else(|| sessions.iter().find(|s| s.state == "connected"));

    SessionOverview {
        active_count,
        primary_user: primary.map(|s| s.user.clone()),
        uptime_secs: primary.map(|s| s.uptime_secs),
        started_at_ms: primary.and_then(|s| s.started_at_ms),
        locked: primary.and_then(|s| s.locked),
        lock_supported: active_count > 0 && interactive_session(),
        sessions,
    }
}

/// Locks the active interactive Windows workstation session via Win32 `LockWorkStation()`.
pub fn execute_session_lock(dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let overview = read_session_overview();
    if !overview.lock_supported {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: HOST_LABEL.into(),
            reason: "no active interactive user session available to lock".into(),
            siblings: vec!["system.session".into()],
        });
    }

    let user_label = overview
        .primary_user
        .as_deref()
        .unwrap_or("active interactive user");
    let native_action = "LockWorkStation()".to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: SESSION_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: Some(serde_json::json!({
                "user": user_label,
                "active_count": overview.active_count,
            })),
            current: Some(serde_json::json!({ "locked": true })),
            message: format!(
                "Dry-run plan: would lock active Windows workstation session for `{user_label}` via `{native_action}`."
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get session".into()),
        });
    }

    crate::console::lock_workstation()?;

    Ok(NamespaceReceipt {
        namespace: "system.session.lock".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: SESSION_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!({
            "user": user_label,
            "active_count": overview.active_count,
        })),
        current: Some(serde_json::json!({ "locked": true })),
        message: format!("Locked active Windows workstation session for `{user_label}`."),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get session".into()),
    })
}

pub(crate) fn interactive_session() -> bool {
    let mut session = 0;
    // SAFETY: session is writable and the process ID belongs to this process.
    unsafe {
        windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            std::process::id(),
            &mut session,
        )
        .is_ok()
            && session != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_filetime_to_unix_ms_converts_and_validates_bounds() {
        // Exact Unix epoch (1970-01-01T00:00:00Z).
        assert_eq!(filetime_to_unix_ms(116_444_736_000_000_000), Some(0));

        // 2024-01-01T00:00:00Z == 1_704_067_200_000 ms since Unix epoch.
        let ft_2024 = 116_444_736_000_000_000_i64 + 1_704_067_200_000_i64 * 10_000;
        assert_eq!(filetime_to_unix_ms(ft_2024), Some(1_704_067_200_000));

        // Sub-millisecond truncation.
        assert_eq!(filetime_to_unix_ms(116_444_736_000_019_999), Some(1));

        // Zero, negative, and pre-1970 timestamps return None.
        assert_eq!(filetime_to_unix_ms(0), None);
        assert_eq!(filetime_to_unix_ms(-1), None);
        assert_eq!(filetime_to_unix_ms(116_444_735_999_999_999), None);
    }
}
