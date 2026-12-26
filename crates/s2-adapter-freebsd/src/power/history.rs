use crate::cmd::run_cmd_capture_bounded;
use std::time::Duration;

pub fn power_history() -> Option<Vec<s2_spec::PowerEvent>> {
    let out = run_cmd_capture_bounded(
        "/usr/bin/env",
        &[
            "LC_ALL=C",
            "TZ=UTC",
            "/usr/bin/last",
            "-n",
            "16",
            "-y",
            "reboot",
            "shutdown",
        ],
        Duration::from_millis(1200),
        65536,
    )
    .ok()?;
    if !out.success {
        return None;
    }
    let rows: Vec<_> = out
        .stdout_string()
        .lines()
        .filter_map(history_row)
        .take(16)
        .collect();
    (!rows.is_empty()).then_some(rows)
}

fn history_row(line: &str) -> Option<s2_spec::PowerEvent> {
    let mut parts = line.split_whitespace();
    let event = match (parts.next()?, parts.next()?) {
        ("boot", "time") => "boot",
        ("shutdown", "time") => "shutdown",
        _ => return None,
    };
    let _weekday = parts.next()?;
    let mon = parts.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|s| *s == mon)?
        + 1;
    let day = parts.next()?.parse::<u8>().ok()?;
    let year = parts.next()?.parse::<u16>().ok()?;
    let (h, m) = parts.next()?.split_once(':')?;
    let h = h.parse::<u8>().ok()?;
    let m = m.parse::<u8>().ok()?;
    if h > 23 || m > 59 || !(1..=31).contains(&day) {
        return None;
    }
    Some(s2_spec::PowerEvent::new(
        event,
        &format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}Z"),
        "recorded",
        "last/utx",
    ))
}

#[test]
fn utx_retains_minute_precision() {
    assert_eq!(
        history_row("shutdown time Wed Jan 7 2026 05:17")
            .unwrap()
            .at_utc,
        "2026-01-07T05:17Z"
    );
    assert!(history_row("user tty Wed Jan 7 2026 05:17").is_none());
}
