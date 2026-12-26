use crate::cmd::run_cmd_capture_bounded;
use s2_spec::{DiagnosticReading as Row, PowerTelemetry};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

pub fn power() -> PowerTelemetry { snapshot().0 }
pub fn batteries() -> Option<Vec<s2_spec::BatteryReading>> { snapshot().1 }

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
    if state.is_none() && !raw.contains("critical") && measure("Remaining capacity", "%").is_none() { return None; }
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
            .map(crate::operator::parse_acpi_supports_s3);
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

pub fn diagnostics() -> Vec<Row> {
    let mut rows = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(2300);
    let run = |exe: &str, args: &[&str]| {
        let timeout = deadline
            .checked_duration_since(Instant::now())?
            .min(Duration::from_millis(800));
        run_cmd_capture_bounded(exe, args, timeout, 256 * 1024)
            .ok()
            .map(|out| out.stdout_string())
    };
    let smart = "/usr/local/sbin/smartctl";
    let va = "/usr/local/bin/vainfo";
    for (dir, prefixes) in [
        ("/dev", &["ada", "nda", "nvd"][..]),
        ("/dev/dri", &["renderD"][..]),
    ] {
        let mut names: Vec<_> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| {
                prefixes.iter().any(|prefix| {
                    name.strip_prefix(prefix)
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
                })
            })
            .collect();
        names.sort();
        for id in names.iter().take(16) {
            let dev = format!("{dir}/{id}");
            if dir == "/dev/dri" {
                if Path::new(va).is_file() {
                    let txt = run(va, &["--display", "drm", "--device", &dev]).unwrap_or_default();
                    s2_engine::diagnostics::profiles(id, &txt, &mut rows);
                }
            } else if Path::new(smart).is_file() {
                let args = if id.starts_with("ada") {
                    vec!["-n", "standby", "-j", "-H", "-A", &dev]
                } else {
                    vec!["-j", "-H", "-A", &dev]
                };
                let json = run(smart, &args)
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                s2_engine::diagnostics::smart(id, &json, &mut rows);
            }
        }
    }
    rows
}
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

fn thermal_rows(text: &str) -> Vec<s2_spec::ThermalReading> {
    let celsius = |v: &str| v.trim().strip_suffix('C')?.parse::<f64>().ok();
    text.lines()
        .filter_map(|line| {
            let (key, raw) = line.split_once(".temperature:")?;
            let kind = if key.starts_with("dev.cpu.") {
                "cpu"
            } else if key.starts_with("hw.acpi.thermal.tz") {
                "zone"
            } else {
                return None;
            };
            let limit = |suffix: &str| {
                text.lines()
                    .find_map(|s| celsius(s.strip_prefix(key)?.strip_prefix(suffix)?))
            };
            s2_spec::ThermalReading::sample(
                kind,
                key,
                "freebsd/sysctl",
                celsius(raw)?,
                limit("._PSV:"),
                limit("._CRT:").or_else(|| limit(".coretemp.tjmax:")),
                None,
            )
        })
        .collect()
}

pub fn thermal() -> Vec<s2_spec::ThermalReading> {
    let mut keys = Vec::new();
    for i in 0..16 {
        for prop in ["temperature", "_PSV", "_CRT"] {
            keys.push(format!("hw.acpi.thermal.tz{i}.{prop}"));
        }
    }
    for i in 0..std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(256)
    {
        keys.push(format!("dev.cpu.{i}.temperature"));
        keys.push(format!("dev.cpu.{i}.coretemp.tjmax"));
    }
    let mut args = vec!["-i"];
    args.extend(keys.iter().map(String::as_str));
    run_cmd_capture_bounded("/sbin/sysctl", &args, Duration::from_millis(600), 65536)
        .map(|out| thermal_rows(&out.stdout_string()))
        .unwrap_or_default()
}

#[test]
fn firmware_is_not_cpu_temperature() {
    let rows = thermal_rows(
        "hw.acpi.thermal.tz0.temperature: 44.1C\nhw.acpi.thermal.tz0._CRT: 95.1C\ndev.cpu.0.temperature: 56.0C",
    );
    assert_eq!(rows[0].component, "zone");
    assert_eq!(rows[0].headroom_c, Some(51.0));
    assert_eq!(rows[1].state, "observed");
}
