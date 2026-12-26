use crate::cmd::run_cmd_capture_bounded;
use s2_spec::PowerTelemetry;
use std::time::{Duration, Instant};

pub fn power() -> PowerTelemetry {
    snapshot().0
}
pub fn batteries() -> Option<Vec<s2_spec::BatteryReading>> {
    snapshot().1
}

pub fn snapshot() -> (PowerTelemetry, Option<Vec<s2_spec::BatteryReading>>) {
    let mut t = summary();
    t.external_online = t.source.as_deref().map(|s| s == "external");
    // ACPI units count registered slots, not installed packs.
    let rows = packs(&t);
    if t.battery_present != Some(false) {
        t.battery_count = None;
        t.battery_present = t.battery_percent.map(|_| true);
    }
    if let Some(rows) = &rows {
        s2_engine::battery::enrich(&mut t, rows);
    }
    (t, rows)
}

fn packs(t: &PowerTelemetry) -> Option<Vec<s2_spec::BatteryReading>> {
    let count = t.battery_count.filter(|n| *n <= 16)?;
    let until = Instant::now() + Duration::from_millis(650);
    (0..count)
        .map(|slot| {
            let out = run_cmd_capture_bounded(
                "/usr/sbin/acpiconf",
                &["-i", &slot.to_string()],
                until.checked_duration_since(Instant::now())?,
                8192,
            )
            .ok()?;
            pack(&out.stdout_string(), slot)
        })
        .collect()
}

fn pack(text: &str, slot: u64) -> Option<s2_spec::BatteryReading> {
    let field = |name: &str| {
        text.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    };
    let measure = |name, unit: &str| {
        field(name)?
            .strip_suffix(unit)?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n != u32::MAX)
            .map(f64::from)
    };
    let raw = field("State")?.to_ascii_lowercase();
    let state = raw
        .split(|c: char| !c.is_ascii_alphabetic())
        .find(|s| matches!(*s, "charging" | "discharging" | "full"))
        .map(String::from);
    if state.is_none() && !raw.contains("critical") && measure("Remaining capacity", "%").is_none()
    {
        return None;
    }
    let design_wh = measure("Design capacity", "mWh").map(|x| x / 1000.);
    let full_wh = measure("Last full capacity", "mWh").map(|x| x / 1000.);
    let percent = measure("Remaining capacity", "%").filter(|p| *p <= 100.);
    let health_percent = s2_engine::battery::percent(full_wh, design_wh).or_else(|| {
        s2_engine::battery::percent(
            measure("Last full capacity", "mAh"),
            measure("Design capacity", "mAh"),
        )
    });
    let time = field("Remaining time").and_then(|v| {
        let (h, m) = v.split_once(':')?;
        let m = m.parse::<u64>().ok().filter(|m| *m < 60)?;
        (h.parse::<u32>().ok().map(u64::from)).map(|h| h * 60 + m)
    });
    Some(s2_spec::BatteryReading {
        id: format!("battery-{}", slot + 1),
        backend: "freebsd/acpiconf".into(),
        percent,
        health_percent,
        energy_wh: percent.zip(full_wh).map(|(p, f)| p * f / 100.),
        full_wh,
        design_wh,
        voltage_v: measure("Present voltage", "mV").map(|x| x / 1000.),
        watts: measure("Present rate", "mW").map(|x| x / 1000.),
        cycle_count: field("Cycle count").and_then(|s| s.parse().ok()),
        critical: (!raw.contains("unknown")).then(|| raw.contains("critical")),
        time_remaining_minutes: time.filter(|_| state.as_deref() == Some("discharging")),
        state,
        ..Default::default()
    })
}

#[test]
fn acpi_pack_units() {
    let p=pack("Design capacity: 5000 mAh\nLast full capacity: 4000 mAh\nState: discharging critical\nRemaining capacity: 5%\nRemaining time: 0:08\nPresent rate: 500 mA",0).unwrap();
    assert_eq!(
        (p.health_percent, p.time_remaining_minutes, p.critical),
        (Some(80.), Some(8), Some(true))
    );
    assert_eq!((p.energy_wh, p.watts), (None, None));
}

fn summary() -> PowerTelemetry {
    let mut t = PowerTelemetry {
        backend: "freebsd/acpi".into(),
        ..Default::default()
    };
    if let Ok(out) = run_cmd_capture_bounded(
        "/sbin/sysctl",
        &[
            "-i",
            "hw.acpi.supported_sleep_state",
            "hw.acpi.acline",
            "hw.acpi.battery.units",
            "hw.acpi.battery.life",
            "hw.acpi.battery.time",
            "hw.acpi.battery.state",
        ],
        Duration::from_millis(600),
        4096,
    ) {
        let text = out.stdout_string();
        let sysctl = |key: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix(':').map(str::trim))
        };
        t.sleep_states = sysctl("hw.acpi.supported_sleep_state").map(str::to_owned);
        t.suspend_available = t
            .sleep_states
            .as_deref()
            .map(crate::power::parse_acpi_supports_s3);
        // S4 in firmware alone does not prove an OS hibernation path.
        t.source = match sysctl("hw.acpi.acline") {
            Some("1") => Some("external".into()),
            Some("0") => Some("battery".into()),
            _ => None,
        };
        t.battery_count = sysctl("hw.acpi.battery.units").and_then(|v| v.parse().ok());
        t.battery_count = t.battery_count.filter(|n| *n > 0);
        t.battery_present = t.battery_count.map(|_| true);
        if t.battery_present == Some(true) {
            t.battery_supported = Some(true);
            t.battery_percent = sysctl("hw.acpi.battery.life")
                .and_then(|s| s.parse::<u8>().ok())
                .filter(|n| *n <= 100)
                .map(f64::from);
            if let Some(state) = sysctl("hw.acpi.battery.state").and_then(|v| v.parse::<u8>().ok())
            {
                if state == 7 {
                    t.battery_present = Some(false);
                    t.battery_count = Some(0);
                    t.battery_percent = None;
                    return t;
                }
                t.battery_critical = Some(state & 4 != 0);
                if state & 1 != 0 {
                    t.battery_state = Some("discharging".into());
                    t.time_remaining_minutes =
                        sysctl("hw.acpi.battery.time").and_then(|v| v.parse().ok());
                } else if state & 2 != 0 {
                    t.battery_state = Some("charging".into())
                }
            }
        }
    }
    t
}
