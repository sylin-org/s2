use crate::sysfs::{command, number, read};
use s2_spec::PowerTelemetry;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn available(method: &str) -> Option<bool> {
    let text = command(
        "busctl",
        &[
            "--system",
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            method,
        ],
        Duration::from_millis(300),
    )?;
    match text.trim() {
        "s \"yes\"" => Some(true),
        "s \"na\"" | "s \"no\"" => Some(false),
        _ => None,
    }
}
fn pack(path: &Path, index: usize) -> s2_spec::BatteryReading {
    use s2_engine::battery::{minutes, percent};
    let n = |key: &str| number(path.join(key));
    let voltage_v = n("voltage_now").map(|v| v / 1e6).filter(|v| *v > 0.);
    let nominal = n("voltage_min_design").map(|v| v / 1e6).filter(|v| *v > 0.);
    let energy = |key: &str, charge: &str| {
        n(key)
            .or_else(|| Some(n(charge)? * nominal?))
            .map(|v| v / 1e6)
    };
    let energy_wh = energy("energy_now", "charge_now");
    let full_wh = energy("energy_full", "charge_full");
    let design_wh = energy("energy_full_design", "charge_full_design");
    let amps = read(path.join("current_now"))
        .and_then(|v| v.parse::<i64>().ok())
        .map(|v| v.unsigned_abs() as f64 / 1e6);
    let watts = n("power_now")
        .map(|p| p / 1e6)
        .or_else(|| Some(amps? * voltage_v?));
    let state = read(path.join("status")).map(|s| s.to_ascii_lowercase());
    let mut row = s2_spec::BatteryReading {
        id: format!("battery-{index}"),
        backend: "linux/sysfs".into(),
        percent: n("capacity")
            .filter(|v| *v <= 100.)
            .or_else(|| percent(energy_wh, full_wh))
            .or_else(|| percent(n("charge_now"), n("charge_full"))),
        health_percent: percent(full_wh, design_wh)
            .or_else(|| percent(n("charge_full"), n("charge_full_design"))),
        energy_wh,
        full_wh,
        design_wh,
        voltage_v,
        watts,
        cycle_count: read(path.join("cycle_count")).and_then(|v| v.parse().ok()),
        temperature_c: read(path.join("temp"))
            .and_then(|v| v.parse::<i32>().ok())
            .map(|v| f64::from(v) / 10.),
        critical: match read(path.join("capacity_level")).as_deref() {
            Some("Critical") => Some(true),
            Some("Low" | "Normal" | "High" | "Full") => Some(false),
            _ => None,
        },
        state,
        ..Default::default()
    };
    let direct = |key: &str| n(key).filter(|s| *s > 0.).map(|s| (s / 60.).floor() as u64);
    let charge = |key: &str| n(key).map(|v| v / 1e6);
    match row.state.as_deref() {
        Some("discharging") => {
            row.time_remaining_minutes = direct("time_to_empty_now")
                .or_else(|| minutes(energy_wh, watts))
                .or_else(|| minutes(charge("charge_now"), amps))
        }
        Some("charging") => {
            row.time_to_full_minutes = direct("time_to_full_now")
                .or_else(|| minutes(full_wh.zip(energy_wh).map(|(f, n)| f - n), watts))
                .or_else(|| {
                    minutes(
                        charge("charge_full")
                            .zip(charge("charge_now"))
                            .map(|(f, n)| f - n),
                        amps,
                    )
                })
        }
        _ => {}
    }
    row
}

fn inventory(root: &Path, t: &mut PowerTelemetry) -> Option<Vec<s2_spec::BatteryReading>> {
    let mut paths = fs::read_dir(root)
        .ok()?
        .map(|e| e.map(|v| v.path()))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    paths.sort();
    let mut packs = Vec::new();
    let mut missing = false;
    let mut slots = 0;
    let mut offline = false;
    for p in paths {
        if read(p.join("scope")).as_deref() == Some("Device") {
            continue;
        }
        match read(p.join("type")).as_deref() {
            Some("Battery") => {
                let slot = slots;
                slots += 1;
                let present = read(p.join("present"));
                if present.as_deref() == Some("0") {
                    continue;
                }
                let row = pack(&p, slot);
                let measured = row.percent.is_some()
                    || row.energy_wh.is_some()
                    || matches!(
                        row.state.as_deref(),
                        Some("charging" | "discharging" | "full")
                    );
                if (present.as_deref() != Some("1") && !measured)
                    || !p.exists()
                    || read(p.join("present")) != present
                {
                    missing = true;
                    continue;
                }
                packs.push(row);
            }
            Some("Mains" | "USB" | "USB_C" | "USB_PD" | "Wireless") => {
                match read(p.join("online")).as_deref() {
                    Some("1") => {
                        t.external_online = Some(true);
                        t.source = Some("external".into());
                    }
                    Some("0") => offline = true,
                    _ => missing = true,
                }
            }
            None => missing = true,
            _ => {}
        }
    }
    if offline && !missing {
        t.external_online.get_or_insert(false);
    }
    if slots > 0 {
        t.battery_supported = Some(true);
    }
    if !packs.is_empty() {
        t.battery_present = Some(true);
    }
    if missing {
        if packs.iter().any(|p| p.critical == Some(true)) {
            t.battery_critical = Some(true);
        }
        return (!packs.is_empty()).then_some(packs);
    }
    if slots > 0 {
        t.battery_present = Some(!packs.is_empty());
        t.battery_count = Some(packs.len() as u64);
    }
    s2_engine::battery::enrich(t, &packs);
    Some(packs)
}
pub fn batteries() -> Option<Vec<s2_spec::BatteryReading>> {
    inventory(
        Path::new("/sys/class/power_supply"),
        &mut PowerTelemetry::default(),
    )
}
pub fn power() -> PowerTelemetry {
    snapshot().0
}
pub fn snapshot() -> (PowerTelemetry, Option<Vec<s2_spec::BatteryReading>>) {
    let mut t = PowerTelemetry {
        backend: "linux/sysfs".into(),
        sleep_states: read("/sys/power/state"),
        governor: read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
        plan: read("/sys/firmware/acpi/platform_profile"),
        ..Default::default()
    };
    if let Some(profile) = command("powerprofilesctl", &["get"], Duration::from_millis(350))
        && matches!(profile.trim(), "balanced" | "power-saver" | "performance")
    {
        t.plan = Some(profile.trim().into());
    }
    let rows = inventory(Path::new("/sys/class/power_supply"), &mut t);
    topology(Path::new("/sys/bus/acpi/devices"), &mut t);
    t.suspend_available = available("CanSuspend");
    t.hibernate_available = available("CanHibernate");
    if t.suspend_available.is_some() || t.hibernate_available.is_some() {
        t.backend.push_str("+logind")
    }
    (t, rows)
}

// Reading ACPI status can execute firmware methods with controller writes.
// Inspect only directory names and the driver's symlink. Missing binding is
// inconclusive even on boards shipping several battery definitions.
fn topology(root: &Path, t: &mut PowerTelemetry) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut links = Vec::new();
    for item in entries {
        let Ok(item) = item else { return };
        if item.file_name().to_string_lossy().starts_with("PNP0C0A:") {
            links.push(fs::read_link(item.path().join("driver")));
        }
    }
    driver_evidence(links, t);
}

fn driver_evidence(links: Vec<std::io::Result<PathBuf>>, t: &mut PowerTelemetry) {
    let nodes = links.len() as u64;
    let mut bound = 0;
    let mut complete = true;
    for link in links {
        match link {
            Ok(d) if d.file_name().is_some_and(|n| n == "battery") => bound += 1,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => complete = false,
            _ => {}
        }
    }
    t.battery_firmware_nodes = Some(nodes);
    if complete {
        t.battery_bound_drivers = Some(bound);
    }
    if bound > 0 {
        t.battery_supported = Some(true);
    }
}

fn slot_signal(log: &str, now: u64) -> Option<s2_spec::HistoricalSignal> {
    let mut latest = None;
    let mut slot = None;
    for line in log.lines() {
        let Some((header, rest)) = line.split_once("ACPI: battery: Slot [") else {
            continue;
        };
        let (id, text) = rest.split_once("] ")?;
        if id.is_empty() || slot.is_some_and(|old| old != id) {
            return None;
        }
        slot = Some(id);
        let state = match text.trim() {
            "(battery absent)" => "absent",
            "(battery present)" => "present",
            _ => return None,
        };
        let (sec, frac) = header.split_whitespace().next()?.split_once('.')?;
        let at = sec
            .parse::<u64>()
            .ok()?
            .checked_mul(1000)?
            .checked_add(frac.get(..3)?.parse::<u64>().ok()?)?;
        if at == 0 || at > now {
            return None;
        }
        if latest
            .as_ref()
            .is_none_or(|s: &s2_spec::HistoricalSignal| s.observed_at_ms < at)
        {
            latest = Some(s2_spec::HistoricalSignal {
                state: state.into(),
                source: "linux/kernel.current_boot".into(),
                observed_at_ms: at,
            });
        }
    }
    latest
}

pub fn last_battery_presence() -> Option<s2_spec::HistoricalSignal> {
    let log = command(
        "journalctl",
        &[
            "--boot=0",
            "--dmesg",
            "--no-pager",
            "-o",
            "short-unix",
            "--grep=ACPI: battery: Slot",
            "-n",
            "16",
        ],
        Duration::from_millis(700),
    )?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    slot_signal(&log, now)
}

#[cfg(test)]
mod evidence_tests {
    use super::*;
    #[test]
    fn declarations_are_not_hardware_and_boot_is_not_live() {
        let mut t = PowerTelemetry::default();
        driver_evidence(
            (0..3)
                .map(|_| Err(std::io::ErrorKind::NotFound.into()))
                .collect(),
            &mut t,
        );
        assert_eq!(
            (
                t.battery_supported,
                t.battery_present,
                t.battery_firmware_nodes,
                t.battery_bound_drivers
            ),
            (None, None, Some(3), Some(0))
        );
        assert_eq!(t.support_basis(), "firmware_only");
        driver_evidence(vec![Ok(PathBuf::from("../../drivers/battery"))], &mut t);
        assert_eq!(
            (t.battery_supported, t.battery_present, t.support_basis()),
            (Some(true), None, "driver_bound")
        );
        let log = "100.123456 kernel: ACPI: battery: Slot [BAT0] (battery absent)";
        let old = slot_signal(log, 101000).unwrap();
        assert_eq!((old.state.as_str(), old.observed_at_ms), ("absent", 100123));
        assert!(slot_signal(log, 99000).is_none());
        assert!(slot_signal(&format!("{log}\n{}", log.replace("BAT0", "BAT1")), 101000).is_none());
        assert!(slot_signal("garbage", 101000).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn battery_estimates_respect_units_direction_and_missing_measurements() {
        let dir = std::env::temp_dir().join(format!(
            "s2-battery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let b = dir.join("BAT0");
        fs::create_dir_all(&b).unwrap();
        for (k, v) in [
            ("type", "Battery"),
            ("status", "Discharging"),
            ("energy_now", "24000000"),
            ("energy_full", "48000000"),
            ("energy_full_design", "60000000"),
            ("power_now", "12000000"),
        ] {
            fs::write(b.join(k), v).unwrap();
        }
        let check = || {
            let mut t = PowerTelemetry::default();
            let _ = inventory(&dir, &mut t);
            t
        };
        let t = check();
        assert_eq!(
            (
                t.battery_percent,
                t.battery_health_percent,
                t.time_remaining_minutes
            ),
            (Some(50.0), Some(80.0), Some(120))
        );
        fs::write(b.join("status"), "Charging").unwrap();
        assert_eq!(check().time_to_full_minutes, Some(120));
        assert_eq!(check().time_remaining_minutes, None);
        fs::write(b.join("power_now"), "0").unwrap();
        assert_eq!(check().time_to_full_minutes, None);
        fs::write(b.join("scope"), "Device").unwrap();
        assert_eq!(check().battery_present, None);
        fs::write(b.join("scope"), "System").unwrap();
        fs::write(b.join("present"), "0").unwrap();
        let empty = check();
        assert_eq!(
            (
                empty.battery_supported,
                empty.battery_present,
                empty.battery_count
            ),
            (Some(true), Some(false), Some(0))
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
