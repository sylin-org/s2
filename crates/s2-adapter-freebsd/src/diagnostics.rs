use crate::cmd::run_cmd_capture_bounded;
use s2_media::ffmpeg::process::executable;
use s2_spec::DiagnosticReading as Row;
use std::fs;
use std::time::{Duration, Instant};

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
    let smart = executable("smartctl");
    for (dir, prefixes) in [
        ("/dev", &["ada", "da", "nda", "nvd"][..]),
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
                crate::display::collect_profiles(id, &dev, run, &mut rows);
            } else if let Some(smart) = smart.as_ref().and_then(|p| p.to_str()) {
                let args = if id.starts_with("ada") || id.starts_with("da") {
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
