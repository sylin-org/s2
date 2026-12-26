use crate::sysfs::{command, dirs, number, read, tool};
use s2_spec::DiagnosticReading as Row;
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};

fn sensors(json: &Value, rows: &mut Vec<Row>) {
    for (chip, data) in json.as_object().into_iter().flatten() {
        for (label, group) in data.as_object().into_iter().flatten() {
            for (k, v) in group.as_object().into_iter().flatten() {
                let Some(value) = v.as_f64() else { continue };
                let Some(input) = k.strip_suffix("_input") else {
                    continue;
                };
                let (metric, unit) = match input.trim_end_matches(|c: char| c.is_ascii_digit()) {
                    "temp" => ("temperature", "°C"),
                    "fan" => ("fan_speed", "rpm"),
                    "power" => ("power", "W"),
                    "in" => ("voltage", "V"),
                    "curr" => ("current", "A"),
                    _ => continue,
                };
                if rows.len() >= 256 {
                    return;
                }
                rows.push(Row::reading(
                    "sensors",
                    &format!("{chip}/{label}"),
                    metric,
                    value,
                    unit,
                    "sensors",
                ));
            }
        }
    }
}
fn nvme(device: &str, json: &Value, rows: &mut Vec<Row>) {
    for (key, metric, unit) in [
        ("temperature", "temperature", "°C"),
        ("percent_used", "endurance_used", "%"),
        ("media_errors", "media_errors", "count"),
        ("avail_spare", "available_spare", "%"),
        ("critical_warning", "critical_warning", "bitmask"),
        ("power_on_hours", "power_on_hours", "h"),
    ] {
        if let Some(mut v) = json[key].as_f64() {
            if key == "temperature" {
                if v == 0.0 || v == 65535.0 {
                    continue;
                }
                v -= 273.15;
                v = (v * 100.0).round() / 100.0;
            }
            rows.push(Row::reading("storage", device, metric, v, unit, "nvme"));
        }
    }
}

pub fn diagnostics() -> Vec<Row> {
    let mut rows = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(2300);
    let probe = |name: &str, args: &[&str]| {
        let time = deadline.checked_duration_since(Instant::now())?;
        command(name, args, time.min(Duration::from_millis(800)))
    };
    let json = |name: &str, args: &[&str]| {
        probe(name, args).and_then(|s| serde_json::from_str::<Value>(&s).ok())
    };
    if let Some(j) = json("sensors", &["-j"]) {
        sensors(&j, &mut rows)
    }
    for zone in dirs("/sys/class/powercap") {
        if let (Some(name), Some(uj)) = (read(zone.join("name")), number(zone.join("energy_uj"))) {
            rows.push(Row::reading(
                "power",
                &name,
                "energy_counter",
                uj / 1e6,
                "J",
                "powercap",
            ));
        }
    }
    for disk in dirs("/sys/block") {
        let Some(name) = disk.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if read(disk.join("removable")).as_deref() != Some("0") {
            continue;
        }
        let Ok(path) = disk.join("device").canonicalize() else {
            continue;
        };
        let dev = format!("/dev/{name}");
        if !Path::new(&dev).exists() {
            continue;
        }
        if name.starts_with("sd")
            && path.iter().any(|s| s.to_string_lossy().starts_with("ata"))
            && tool("smartctl").is_some()
        {
            let j =
                json("smartctl", &["-n", "standby", "-j", "-H", "-A", &dev]).unwrap_or_default();
            s2_engine::diagnostics::smart(name, &j, &mut rows);
        } else if name.starts_with("nvme")
            && read(disk.join("device/transport")).as_deref() == Some("pcie")
            && tool("nvme").is_some()
        {
            if let Some(j) = json("nvme", &["smart-log", &dev, "-o", "json"]) {
                nvme(name, &j, &mut rows)
            } else {
                rows.push(Row::status(
                    "storage",
                    name,
                    "nvme_health",
                    "unavailable",
                    "nvme",
                ))
            }
        }
    }
    if tool("vainfo").is_some() {
        for dev in dirs("/dev/dri") {
            if let Some(name) = dev.file_name().and_then(|s| s.to_str())
                && name.starts_with("renderD")
            {
                let text = probe(
                    "vainfo",
                    &["--display", "drm", "--device", &dev.to_string_lossy()],
                )
                .unwrap_or_default();
                s2_engine::diagnostics::profiles(name, &text, &mut rows);
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn convert_nvme_kelvin_and_ignore_non_input_fields() {
        let mut rows = Vec::new();
        nvme("disk", &serde_json::json!({"temperature":323}), &mut rows);
        sensors(
            &serde_json::json!({"chip":{"CPU":{"temp1_input":35,"temp1_crit":90}}}),
            &mut rows,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].value, Some(49.85));
        assert_eq!(rows[1].value, Some(35.0));
    }
}
