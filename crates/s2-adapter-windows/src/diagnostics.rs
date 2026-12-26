use s2_spec::DiagnosticReading as Row;
use std::env;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub fn diagnostics() -> Vec<Row> {
    let mut rows = Vec::new();
    let Some(program) = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .iter()
        .filter_map(env::var_os)
        .map(|dir| PathBuf::from(dir).join("smartmontools/bin/smartctl.exe"))
        .find(|p| p.is_file())
    else {
        return rows;
    };
    let end = Instant::now() + Duration::from_millis(2300);
    let probe = |args: &[&str]| {
        let timeout = end
            .checked_duration_since(Instant::now())?
            .min(Duration::from_millis(750));
        crate::packages::smart_json(&program, args, timeout)
    };
    let scan = probe(&["--scan", "-j"]).unwrap_or_default();
    let Some(disks) = scan["devices"].as_array() else {
        return vec![Row::status(
            "storage",
            "host",
            "smart_scan",
            "unavailable",
            "smartctl",
        )];
    };
    for disk in disks.iter().take(16) {
        let Some(path) = disk["name"].as_str() else {
            continue;
        };
        let Some(id) = path.strip_prefix("/dev/") else {
            continue;
        };
        if !id.bytes().all(|c| c.is_ascii_alphanumeric()) || !id.starts_with("sd") {
            continue;
        }
        let args = if disk["type"] == "nvme" {
            vec!["-j", "-H", "-A", path]
        } else {
            vec!["-n", "standby", "-j", "-H", "-A", path]
        };
        s2_engine::diagnostics::smart(id, &probe(&args).unwrap_or_default(), &mut rows);
    }
    rows
}
