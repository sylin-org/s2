use crate::cmd::run_cmd_capture_bounded;
use std::time::Duration;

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
