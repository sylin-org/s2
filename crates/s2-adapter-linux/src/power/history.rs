use crate::sysfs::{command, read};
use serde_json::Value;
use std::time::Duration;

pub fn power_inhibitors() -> Option<Vec<s2_spec::PowerInhibitor>> {
    let json = command(
        "busctl",
        &[
            "--json=short",
            "--system",
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "ListInhibitors",
        ],
        Duration::from_millis(900),
    )?;
    parse_inhibitors(&serde_json::from_str(&json).ok()?)
}

fn parse_inhibitors(value: &Value) -> Option<Vec<s2_spec::PowerInhibitor>> {
    if value["type"] != "a(ssssuu)" {
        return None;
    }
    let mut rows = Vec::new();
    for lock in value["data"][0].as_array()? {
        // The name and reason are supplied by applications. Publish only known labels.
        let holder = match lock[1].as_str()? {
            name @ ("NetworkManager"
            | "ModemManager"
            | "UPower"
            | "Realtime Kit"
            | "Unattended Upgrades Shutdown"
            | "PowerDevil"
            | "GNOME Shell"
            | "bluetoothd"
            | "wpa_supplicant"
            | "gsd-power"
            | "gsd-media-keys"
            | "xfce4-power-manager"
            | "systemd-logind"
            | "power-profiles-daemon") => name,
            _ => "other",
        };
        let effect = match lock[3].as_str()? {
            s @ ("block" | "delay" | "block-weak") => s,
            _ => "unknown",
        };
        for scope in lock[0].as_str()?.split(':') {
            let scope = match scope {
                "sleep" | "idle" | "shutdown" => scope,
                // Handling a lid or power key replaces the default action. It
                // does not veto an explicit request to suspend.
                "handle-lid-switch"
                | "handle-suspend-key"
                | "handle-hibernate-key"
                | "handle-power-key"
                | "handle-reboot-key" => scope,
                _ => continue,
            };
            rows.push(s2_spec::PowerInhibitor::new(
                scope, effect, holder, "login1",
            ));
        }
    }
    Some(rows)
}

fn history_row(line: &str) -> Option<s2_spec::PowerEvent> {
    let mut parts = line.split_whitespace();
    let event = match (parts.next()?, parts.next()?, parts.next()?) {
        ("reboot", "system", "boot") => "boot",
        ("shutdown", "system", "down") => "shutdown",
        _ => return None,
    };
    let iso = parts.find(|s| s.as_bytes().get(10) == Some(&b'T'))?;
    let time = iso.get(..19)?;
    if !matches!(&iso[19..], "+0000" | "+00:00" | "Z")
        || !time.bytes().zip(b"0000-00-00T00:00:00").all(|(b, &p)| {
            if p == b'0' {
                b.is_ascii_digit()
            } else {
                b == p
            }
        })
    {
        return None;
    }
    let evidence = if event == "boot" && parts.any(|s| s == "crash") {
        "session_ended_uncleanly"
    } else {
        "recorded"
    };
    Some(s2_spec::PowerEvent::new(
        event,
        &format!("{time}Z"),
        evidence,
        "last",
    ))
}

fn recent_events(output: &str) -> Vec<s2_spec::PowerEvent> {
    // Some last implementations group a boot with the shutdown that ended
    // its session. Order by the UTC event time before applying any limit.
    let mut rows: Vec<_> = output.lines().filter_map(history_row).collect();
    rows.sort_by(|a, b| b.at_utc.cmp(&a.at_utc));
    rows.truncate(16);
    rows
}

pub fn power_history() -> Option<Vec<s2_spec::PowerEvent>> {
    if let Some(output) = command(
        "last",
        &[
            "-x",
            "-n",
            "16",
            "--time-format",
            "iso",
            "reboot",
            "shutdown",
        ],
        Duration::from_millis(1200),
    ) {
        let rows = recent_events(&output);
        if !rows.is_empty() {
            return Some(rows);
        }
    }
    // BusyBox last may lack system event support. Only report the current boot.
    let stat = read("/proc/stat")?;
    let boot = stat
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .parse::<i64>()
        .ok()?;
    Some(vec![s2_spec::PowerEvent::new(
        "boot",
        &crate::clock::format_unix_utc(boot),
        "current_boot_only",
        "proc/stat",
    )])
}

#[cfg(test)]
mod power_tests {
    use super::*;
    #[test]
    fn last_may_group_rows_by_session_instead_of_time() {
        let rows = recent_events(
            "reboot system boot linux 2026-01-01T11:00:00+0000\n\
             reboot system boot linux 2026-01-01T08:00:00+0000\n\
             shutdown system down linux 2026-01-01T10:00:00+0000",
        );
        assert_eq!(rows[1].event, "shutdown");
    }

    #[test]
    fn splits_actions_without_exporting_free_text() {
        let v = serde_json::json!({"type":"a(ssssuu)","data":[[["sleep:shutdown","private","secret","delay",0,42],["handle-lid-switch","other","","block",1,5]]]});
        let r = parse_inhibitors(&v).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].effect, "delay");
        assert_eq!(r[1].scope, "shutdown");
        assert_eq!(r[2].scope, "handle-lid-switch");
        assert!(!serde_json::to_string(&r).unwrap().contains("private"));
        assert!(parse_inhibitors(&Value::Null).is_none());
        assert!(
            parse_inhibitors(&serde_json::json!({"type":"a(ssssuu)","data":[[]]}))
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn history_distinguishes_boot_and_end_of_session() {
        let r = history_row("reboot system boot kernel 2026-01-01T08:15:12+0000 - crash").unwrap();
        assert_eq!(r.at_utc, "2026-01-01T08:15:12Z");
        assert_eq!(r.evidence, "session_ended_uncleanly");
        assert_eq!(
            history_row("shutdown system down linux 2026-01-01T00:00:05+00:00")
                .unwrap()
                .event,
            "shutdown"
        );
        assert!(history_row("reboot pts/0 terminal 2026-01-01T00:00:05+00:00").is_none());
    }
}
