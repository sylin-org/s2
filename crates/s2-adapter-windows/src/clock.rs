use crate::elapsed_ms;
use crate::identity::is_process_token_elevated;
use crate::win32_util::from_wide_slice;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue,
};
use std::collections::BTreeMap;
use std::process::Command;
use std::time::Instant;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation, GetTimeZoneInformation,
    TIME_ZONE_INFORMATION,
};

pub const CLOCK_BACKEND: &str = "windows/win32-clock+w32tm";

fn read_utc_rfc3339() -> String {
    // SAFETY: `GetSystemTime` is a pure read-only Win32 call.
    let st = unsafe { GetSystemTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

fn format_utc_offset(bias_minutes: i32) -> String {
    // Win32 defines `UTC = local + bias`, so RFC-3339 offset is `-bias`.
    let offset_min = -bias_minutes;
    let sign = if offset_min >= 0 { '+' } else { '-' };
    let abs = offset_min.unsigned_abs();
    let hours = abs / 60;
    let mins = abs % 60;
    format!("{sign}{hours:02}:{mins:02}")
}

fn read_local_rfc3339() -> String {
    // SAFETY: `GetLocalTime` and `GetTimeZoneInformation` are read-only Win32 calls.
    let lt = unsafe { GetLocalTime() };
    let mut tzi = TIME_ZONE_INFORMATION::default();
    let tz_id = unsafe { GetTimeZoneInformation(&mut tzi) };
    let extra_bias = match tz_id {
        1 => tzi.StandardBias,
        2 => tzi.DaylightBias,
        _ => 0,
    };
    let total_bias = tzi.Bias.saturating_add(extra_bias);
    let offset = format_utc_offset(total_bias);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{offset}",
        lt.wYear, lt.wMonth, lt.wDay, lt.wHour, lt.wMinute, lt.wSecond
    )
}

fn read_timezone_name() -> String {
    let mut dtzi = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `dtzi` is zero-initialized and owned on the stack.
    let _ = unsafe { GetDynamicTimeZoneInformation(&mut dtzi) };
    let key_name = from_wide_slice(&dtzi.TimeZoneKeyName);
    if !key_name.trim().is_empty() {
        return key_name;
    }
    from_wide_slice(&dtzi.StandardName)
}

/// Parses `w32tm /query /status` output into `(ntp_synced, ntp_server)`.
pub(crate) fn parse_w32tm_status(output: &str, success: bool) -> (bool, String) {
    if !success {
        return (false, String::new());
    }
    let mut source = String::new();
    let mut stratum: Option<u32> = None;
    let mut leap_unsynced = false;

    for line in output.lines() {
        let trimmed = line.trim();
        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let key_low = key.trim().to_ascii_lowercase();
        let val_trimmed = val.trim();
        if key_low == "source" {
            // Strip trailing `,0x9` peer flags if present.
            let cleaned = val_trimmed.split(',').next().unwrap_or(val_trimmed).trim();
            source = cleaned.to_owned();
        } else if key_low == "stratum" {
            stratum = val_trimmed
                .split_whitespace()
                .next()
                .and_then(|tok| tok.parse::<u32>().ok());
        } else if key_low == "leap indicator"
            && (val_trimmed.starts_with('3')
                || val_trimmed
                    .to_ascii_lowercase()
                    .contains("not synchronized"))
        {
            leap_unsynced = true;
        }
    }

    let src_low = source.to_ascii_lowercase();
    let is_local_unsynced =
        source.is_empty() || src_low.contains("local cmos") || src_low.contains("free-running");
    let stratum_ok = stratum.is_none_or(|s| (1..=15).contains(&s));
    let synced = !is_local_unsynced && !leap_unsynced && stratum_ok;
    (synced, source)
}

fn query_ntp_status() -> (bool, String) {
    let Ok(out) = Command::new("w32tm").args(["/query", "/status"]).output() else {
        return (false, String::new());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    parse_w32tm_status(&text, out.status.success())
}

pub fn get_clock_subtree() -> Result<NamespaceReadReport, S2Error> {
    let utc = read_utc_rfc3339();
    let local = read_local_rfc3339();
    let timezone = read_timezone_name();
    let (ntp_synced, ntp_server) = query_ntp_status();

    let mut entries = BTreeMap::new();
    entries.insert("utc".into(), serde_json::json!(utc));
    entries.insert("local".into(), serde_json::json!(local));
    entries.insert("timezone".into(), serde_json::json!(timezone));
    entries.insert("ntp_synced".into(), serde_json::json!(ntp_synced));
    entries.insert("ntp_server".into(), serde_json::json!(ntp_server));

    Ok(NamespaceReadReport {
        namespace: "system.clock".into(),
        kind: NamespaceKind::Subtree,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Public,
        backend: CLOCK_BACKEND.into(),
        value: NamespaceValue::Subtree { entries },
    })
}

pub fn get_utc_report() -> Result<NamespaceReadReport, S2Error> {
    Ok(NamespaceReadReport {
        namespace: "system.clock.utc".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Public,
        backend: CLOCK_BACKEND.into(),
        value: NamespaceValue::DateTime {
            value: read_utc_rfc3339(),
        },
    })
}

pub fn get_local_report() -> Result<NamespaceReadReport, S2Error> {
    Ok(NamespaceReadReport {
        namespace: "system.clock.local".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Public,
        backend: CLOCK_BACKEND.into(),
        value: NamespaceValue::DateTime {
            value: read_local_rfc3339(),
        },
    })
}

pub fn get_timezone_report() -> Result<NamespaceReadReport, S2Error> {
    Ok(NamespaceReadReport {
        namespace: "system.clock.timezone".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Privileged,
        backend: CLOCK_BACKEND.into(),
        value: NamespaceValue::String {
            value: read_timezone_name(),
        },
    })
}

pub fn get_ntp_synced_report() -> Result<NamespaceReadReport, S2Error> {
    let (synced, _) = query_ntp_status();
    Ok(NamespaceReadReport {
        namespace: "system.clock.ntp.synced".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Public,
        backend: CLOCK_BACKEND.into(),
        value: NamespaceValue::Bool { value: synced },
    })
}

pub fn get_ntp_server_report() -> Result<NamespaceReadReport, S2Error> {
    let (_, server) = query_ntp_status();
    Ok(NamespaceReadReport {
        namespace: "system.clock.ntp.server".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Public,
        backend: CLOCK_BACKEND.into(),
        value: NamespaceValue::String { value: server },
    })
}

pub fn set_timezone(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let tz = args
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| S2Error::Parse {
            message: "missing timezone identifier for `system.clock.timezone`".into(),
            hint: "Example: `s2 set clock.timezone \"UTC\" --dry-run` (use Windows TZ key name from `tzutil /l`)".into(),
        })?;
    let prev = read_timezone_name();
    let elevated = is_process_token_elevated();
    let native_action = format!("tzutil /s \"{tz}\"");

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.clock.timezone".into(),
            verb: "set".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: CLOCK_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(tz)),
            message: format!(
                "Dry-run plan: would set host timezone -> `{tz}` ({})",
                if elevated {
                    "authorized under elevated token"
                } else {
                    "requires administrator elevation"
                }
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock.timezone".into()),
        });
    }

    if !elevated {
        return Ok(NamespaceReceipt {
            namespace: "system.clock.timezone".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "elevation_required".into(),
            backend: CLOCK_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(prev)),
            current: Some(serde_json::json!(prev)),
            message: "Setting Windows host timezone requires an elevated administrator token."
                .into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock.timezone".into()),
        });
    }

    let output = Command::new("tzutil")
        .args(["/s", tz])
        .output()
        .map_err(|e| S2Error::Adapter(format!("failed to invoke `tzutil /s`: {e}")))?;
    if !output.status.success() {
        let detail = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return Err(S2Error::Adapter(format!(
            "tzutil /s \"{tz}\" failed (exit {:?}): {detail}",
            output.status.code()
        )));
    }

    let current = read_timezone_name();
    Ok(NamespaceReceipt {
        namespace: "system.clock.timezone".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: CLOCK_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!(prev)),
        current: Some(serde_json::json!(current)),
        message: format!("Set host timezone -> `{current}`"),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.clock.timezone".into()),
    })
}

pub fn run_clock_sync(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let server = args.first().map(|s| s.trim()).filter(|s| !s.is_empty());

    if let Some(srv) = server
        && srv.chars().any(|c| {
            c.is_whitespace() || matches!(c, '&' | '|' | ';' | '>' | '<' | '"' | '\'' | '`')
        })
    {
        return Err(S2Error::Query {
            domain: "system.clock.sync".into(),
            message: format!("invalid NTP server token `{srv}`"),
            hint: "Provide a clean hostname or IP address (e.g. `time.windows.com`).".into(),
        });
    }

    let (prev_synced, prev_server) = query_ntp_status();
    let elevated = is_process_token_elevated();
    let native_action = match server {
        Some(srv) => format!(
            "w32tm /config /manualpeerlist:{srv} /syncfromflags:manual /update && w32tm /resync"
        ),
        None => "w32tm /resync".to_owned(),
    };

    if dry_run {
        let planned_server = server.unwrap_or(&prev_server);
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: CLOCK_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!({
                "ntp_synced": prev_synced,
                "ntp_server": prev_server
            })),
            current: Some(serde_json::json!({
                "ntp_synced": true,
                "ntp_server": planned_server
            })),
            message: format!(
                "Dry-run plan: would synchronize Windows clock{} ({})",
                server
                    .map(|s| format!(" against `{s}`"))
                    .unwrap_or_default(),
                if elevated {
                    "authorized under elevated token"
                } else {
                    "requires administrator elevation"
                }
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    if !elevated {
        return Ok(NamespaceReceipt {
            namespace: "system.clock.sync".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "elevation_required".into(),
            backend: CLOCK_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!({
                "ntp_synced": prev_synced,
                "ntp_server": prev_server
            })),
            current: Some(serde_json::json!({
                "ntp_synced": prev_synced,
                "ntp_server": prev_server
            })),
            message:
                "Synchronizing Windows Time (`w32tm`) requires an elevated administrator token."
                    .into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.clock".into()),
        });
    }

    if let Some(srv) = server {
        let peer_arg = format!("/manualpeerlist:{srv}");
        let cfg = Command::new("w32tm")
            .args(["/config", &peer_arg, "/syncfromflags:manual", "/update"])
            .output()
            .map_err(|e| S2Error::Adapter(format!("failed to invoke `w32tm /config`: {e}")))?;
        if !cfg.status.success() {
            let detail = format!(
                "{} {}",
                String::from_utf8_lossy(&cfg.stdout).trim(),
                String::from_utf8_lossy(&cfg.stderr).trim()
            );
            return Err(S2Error::Adapter(format!(
                "w32tm /config failed: {}",
                detail.trim()
            )));
        }
    }

    let resync = Command::new("w32tm")
        .args(["/resync"])
        .output()
        .map_err(|e| S2Error::Adapter(format!("failed to invoke `w32tm /resync`: {e}")))?;
    if !resync.status.success() {
        let detail = format!(
            "{} {}",
            String::from_utf8_lossy(&resync.stdout).trim(),
            String::from_utf8_lossy(&resync.stderr).trim()
        );
        return Err(S2Error::Adapter(format!(
            "w32tm /resync failed: {}",
            detail.trim()
        )));
    }

    let (cur_synced, cur_server) = query_ntp_status();
    Ok(NamespaceReceipt {
        namespace: "system.clock.sync".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: CLOCK_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!({
            "ntp_synced": prev_synced,
            "ntp_server": prev_server
        })),
        current: Some(serde_json::json!({
            "ntp_synced": cur_synced,
            "ntp_server": cur_server
        })),
        message: format!(
            "Synchronized Windows clock via `w32tm`{}",
            server
                .map(|s| format!(" against `{s}`"))
                .unwrap_or_default()
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.clock".into()),
    })
}
