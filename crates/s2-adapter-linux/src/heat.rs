//! Demand-only reads. Do not confuse historical throttle counters with active throttling.
use super::telemetry::{command, dirs, read};
use s2_spec::ThermalReading as Sample;
use std::{path::Path, time::Duration};

fn hwmon(root: &Path) -> Vec<Sample> {
    let mut rows = Vec::new();
    for dir in dirs(root).into_iter().take(128) {
        let Some(name) = read(dir.join("name")) else {
            continue;
        };
        let kind = match name.as_str() {
            "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" | "cpu_thermal_zone"
            | "soc_dts0" | "soc_dts1" => "cpu",
            "amdgpu" | "nouveau" | "i915" | "xe" => "gpu",
            "acpitz" | "soc_thermal" => "zone",
            _ => continue,
        };
        for entry in dirs(&dir) {
            let Some(key) = entry
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix("_input"))
            else {
                continue;
            };
            if !key
                .strip_prefix("temp")
                .is_some_and(|n| n.parse::<u32>().is_ok())
            {
                continue;
            }
            let value = |suffix: &str| {
                read(dir.join(format!("{key}_{suffix}")))?
                    .parse::<i64>()
                    .ok()
                    .map(|v| v as f64 / 1000.0)
            };
            let Some(temp) = value("input") else { continue };
            if let Some(row) = Sample::sample(
                kind,
                &format!("{name}/{key}"),
                "linux/hwmon",
                temp,
                value("max"),
                value("crit"),
                None,
            ) {
                rows.push(row);
            }
            if rows.len() >= 512 {
                return rows;
            }
        }
    }
    rows
}

fn nvidia(text: &str, rows: &mut Vec<Sample>) {
    for (i, line) in text.lines().take(32).enumerate() {
        let mut parts = line.split(',').map(str::trim);
        let Some(temp) = parts.next().and_then(|s| s.parse::<f64>().ok()) else {
            continue;
        };
        let throttle = match (parts.next(), parts.next()) {
            (Some("Active"), _) | (_, Some("Active")) => Some(true),
            (Some("Not Active"), Some("Not Active")) => Some(false),
            _ => None,
        };
        if let Some(row) = Sample::sample(
            "gpu",
            &format!("gpu-{i}"),
            "linux/nvidia-smi",
            temp,
            None,
            None,
            throttle,
        ) {
            rows.push(row);
        }
    }
}
pub(super) fn thermal() -> Vec<Sample> {
    let mut rows = hwmon(Path::new("/sys/class/hwmon"));
    if Path::new("/dev/nvidiactl").exists()
        && let Some(text) = command(
            "nvidia-smi",
            &[
                "--query-gpu=temperature.gpu,clocks_event_reasons.sw_thermal_slowdown,clocks_event_reasons.hw_thermal_slowdown",
                "--format=csv,noheader,nounits",
            ],
            Duration::from_millis(750),
        )
    {
        nvidia(&text, &mut rows);
    }
    rows
}
#[test]
fn only_explicit_slowdown_is_throttling() {
    let mut rows = vec![];
    nvidia(
        "64, Not Active, Not Active\n81.4, Active, [N/A]\n45, [N/A], [N/A]\nN/A, N/A, N/A",
        &mut rows,
    );
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].throttled, Some(false));
    assert_eq!(rows[1].state, "throttled");
    assert_eq!(rows[2].throttled, None);
}
