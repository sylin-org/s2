use s2_engine::{HostFacts, S2Error};
use std::collections::HashSet;
use std::fs;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsReleaseInfo {
    pub pretty_name: String,
    pub version_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuInfoSummary {
    pub cpu_brand: String,
    pub physical_cores: u32,
    pub logical_cpus: u32,
}

/// Snapshot of aggregate CPU jiffies from `/proc/stat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuStatSample {
    pub total: u64,
    pub idle: u64,
}

/// Parses `/etc/os-release` (key=value shell syntax).
pub fn parse_os_release(content: &str) -> OsReleaseInfo {
    let mut pretty_name = None;
    let mut name = None;
    let mut version = None;
    let mut version_id = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let cleaned = unquote_os_release_value(val.trim());
        match key.trim() {
            "PRETTY_NAME" => pretty_name = Some(cleaned),
            "NAME" => name = Some(cleaned),
            "VERSION" => version = Some(cleaned),
            "VERSION_ID" => version_id = Some(cleaned),
            _ => {}
        }
    }

    let resolved_pretty = pretty_name
        .filter(|s| !s.is_empty())
        .or_else(|| match (name, version) {
            (Some(n), Some(v)) if !n.is_empty() && !v.is_empty() => Some(format!("{n} {v}")),
            (Some(n), _) if !n.is_empty() => Some(n),
            _ => None,
        })
        .unwrap_or_else(|| "Linux".to_owned());

    OsReleaseInfo {
        pretty_name: resolved_pretty,
        version_id: version_id.unwrap_or_default(),
    }
}

fn unquote_os_release_value(val: &str) -> String {
    let trimmed = if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
        || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
    {
        &val[1..val.len() - 1]
    } else {
        val
    };
    trimmed
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
        .replace("\\$", "$")
}

/// Parses `/proc/cpuinfo` into CPU brand, physical core count, and logical CPU count.
pub fn parse_cpuinfo(content: &str) -> CpuInfoSummary {
    let mut cpu_brand: Option<String> = None;
    let mut logical_cpus: u32 = 0;

    let mut cur_phys_id: Option<u32> = None;
    let mut cur_core_id: Option<u32> = None;
    let mut cur_cpu_cores: Option<u32> = None;

    let mut unique_cores: HashSet<(u32, u32)> = HashSet::new();
    let mut socket_core_counts: HashSet<(u32, u32)> = HashSet::new();

    let flush_stanza = |phys: &mut Option<u32>,
                        core: &mut Option<u32>,
                        cores: &mut Option<u32>,
                        unique_cores: &mut HashSet<(u32, u32)>,
                        socket_core_counts: &mut HashSet<(u32, u32)>| {
        if let (Some(p), Some(c)) = (*phys, *core) {
            unique_cores.insert((p, c));
        }
        if let Some(n) = *cores {
            socket_core_counts.insert((phys.unwrap_or(0), n));
        }
        *phys = None;
        *core = None;
        *cores = None;
    };

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush_stanza(
                &mut cur_phys_id,
                &mut cur_core_id,
                &mut cur_cpu_cores,
                &mut unique_cores,
                &mut socket_core_counts,
            );
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "processor" => {
                logical_cpus = logical_cpus.saturating_add(1);
            }
            "model name" | "Model" | "Hardware" | "cpu model" => {
                if cpu_brand.is_none() && !val.is_empty() {
                    cpu_brand = Some(val.to_owned());
                }
            }
            "physical id" => {
                cur_phys_id = val.parse::<u32>().ok();
            }
            "core id" => {
                cur_core_id = val.parse::<u32>().ok();
            }
            "cpu cores" => {
                cur_cpu_cores = val.parse::<u32>().ok();
            }
            _ => {}
        }
    }
    flush_stanza(
        &mut cur_phys_id,
        &mut cur_core_id,
        &mut cur_cpu_cores,
        &mut unique_cores,
        &mut socket_core_counts,
    );

    let physical_cores = if !unique_cores.is_empty() {
        unique_cores.len() as u32
    } else if !socket_core_counts.is_empty() {
        socket_core_counts.iter().map(|(_, c)| *c).sum()
    } else {
        logical_cpus
    };

    CpuInfoSummary {
        cpu_brand: cpu_brand.unwrap_or_else(|| "Unknown CPU".to_owned()),
        physical_cores,
        logical_cpus,
    }
}

/// Parses uptime in whole seconds from `/proc/uptime`.
pub fn parse_uptime(content: &str) -> u64 {
    content
        .split_whitespace()
        .next()
        .and_then(|tok| tok.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.floor() as u64)
        .unwrap_or(0)
}

/// Parses the aggregate `cpu ` line from `/proc/stat`.
/// Sums the first 8 columns (`user..=steal`), avoiding double-counting `guest`/`guest_nice`.
pub fn parse_proc_stat_cpu(content: &str) -> Option<CpuStatSample> {
    for line in content.lines() {
        let Some(rest) = line.strip_prefix("cpu ") else {
            continue;
        };
        let fields: Vec<u64> = rest
            .split_whitespace()
            .take(8)
            .filter_map(|t| t.parse::<u64>().ok())
            .collect();
        if fields.len() < 4 {
            return None;
        }
        let idle = fields[3].saturating_add(fields.get(4).copied().unwrap_or(0));
        let total: u64 = fields.iter().copied().fold(0u64, u64::saturating_add);
        return Some(CpuStatSample { total, idle });
    }
    None
}

/// Computes normalized `0.0..=1.0` CPU utilization ratio across two `/proc/stat` snapshots.
pub fn compute_cpu_usage_ratio(prev: CpuStatSample, curr: CpuStatSample) -> f64 {
    let delta_total = curr.total.saturating_sub(prev.total);
    if delta_total == 0 {
        return 0.0;
    }
    let delta_idle = curr.idle.saturating_sub(prev.idle);
    let busy = delta_total.saturating_sub(delta_idle);
    let ratio = (busy as f64 / delta_total as f64).clamp(0.0, 1.0);
    (ratio * 10_000.0).round() / 10_000.0
}

fn sample_cpu_usage(cache: &Mutex<Option<CpuStatSample>>) -> f64 {
    let Some(first_sample) = fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| parse_proc_stat_cpu(&s))
    else {
        return 0.0;
    };

    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };

    if let Some(prev) = *guard {
        *guard = Some(first_sample);
        if first_sample.total > prev.total {
            return compute_cpu_usage_ratio(prev, first_sample);
        }
    }

    // Cold first call (or identical jiffies tick): take a brief 50ms delta sample.
    drop(guard);
    thread::sleep(Duration::from_millis(50));
    let second_sample = fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| parse_proc_stat_cpu(&s));

    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };

    match second_sample {
        Some(curr) => {
            *guard = Some(curr);
            compute_cpu_usage_ratio(first_sample, curr)
        }
        None => {
            *guard = Some(first_sample);
            0.0
        }
    }
}

/// Reads the current Linux hostname from `/proc/sys/kernel/hostname`, falling back
/// to `/etc/hostname`, then the `hostname` binary, then `"localhost"`.
pub fn read_hostname() -> String {
    if let Ok(s) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(s) = fs::read_to_string("/etc/hostname") {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(out) = std::process::Command::new("hostname").output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout);
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "localhost".to_owned()
}

/// Reads live Linux host facts from `/etc/os-release` and `/proc`.
pub fn read_host_facts(cpu_cache: &Mutex<Option<CpuStatSample>>) -> Result<HostFacts, S2Error> {
    let os_release_raw = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    let os_info = parse_os_release(&os_release_raw);

    let kernel_build = fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "unknown".to_owned());

    let hostname = read_hostname();

    let cpuinfo_raw = fs::read_to_string("/proc/cpuinfo")
        .map_err(|e| S2Error::Adapter(format!("failed to read /proc/cpuinfo: {e}")))?;
    let mut cpu = parse_cpuinfo(&cpuinfo_raw);
    if cpu.logical_cpus == 0 {
        cpu.logical_cpus = thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
    }
    if cpu.physical_cores == 0 {
        cpu.physical_cores = cpu.logical_cpus;
    }

    let uptime_secs = fs::read_to_string("/proc/uptime")
        .map(|s| parse_uptime(&s))
        .unwrap_or(0);

    let cpu_usage_ratio = sample_cpu_usage(cpu_cache);

    Ok(HostFacts {
        hostname,
        os_family: "linux".to_owned(),
        os_version: os_info.pretty_name,
        kernel_build,
        arch: std::env::consts::ARCH.to_owned(),
        cpu_brand: cpu.cpu_brand,
        physical_cores: cpu.physical_cores,
        logical_cpus: cpu.logical_cpus,
        cpu_usage_ratio,
        uptime_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_os_release_for_cachyos_and_alpine() {
        let cachy = r#"
NAME="CachyOS Linux"
PRETTY_NAME="CachyOS"
ID=cachyos
ID_LIKE=arch
BUILD_ID=rolling
VERSION_ID="2026.04"
"#;
        let parsed = parse_os_release(cachy);
        assert_eq!(parsed.pretty_name, "CachyOS");
        assert_eq!(parsed.version_id, "2026.04");

        let alpine = r#"
NAME="Alpine Linux"
ID=alpine
VERSION_ID=3.21.3
PRETTY_NAME="Alpine Linux v3.21"
HOME_URL="https://alpinelinux.org/"
"#;
        let parsed_alpine = parse_os_release(alpine);
        assert_eq!(parsed_alpine.pretty_name, "Alpine Linux v3.21");
        assert_eq!(parsed_alpine.version_id, "3.21.3");
    }

    #[test]
    fn parses_cpuinfo_physical_and_logical_topology() {
        let cpuinfo = "\
processor\t: 0
vendor_id\t: AuthenticAMD
model name\t: AMD Ryzen 9 7950X 16-Core Processor
physical id\t: 0
core id\t\t: 0
cpu cores\t: 2

processor\t: 1
vendor_id\t: AuthenticAMD
model name\t: AMD Ryzen 9 7950X 16-Core Processor
physical id\t: 0
core id\t\t: 1
cpu cores\t: 2

processor\t: 2
vendor_id\t: AuthenticAMD
model name\t: AMD Ryzen 9 7950X 16-Core Processor
physical id\t: 0
core id\t\t: 0
cpu cores\t: 2

processor\t: 3
vendor_id\t: AuthenticAMD
model name\t: AMD Ryzen 9 7950X 16-Core Processor
physical id\t: 0
core id\t\t: 1
cpu cores\t: 2
";
        let summary = parse_cpuinfo(cpuinfo);
        assert_eq!(summary.cpu_brand, "AMD Ryzen 9 7950X 16-Core Processor");
        assert_eq!(summary.physical_cores, 2);
        assert_eq!(summary.logical_cpus, 4);
    }

    #[test]
    fn parses_uptime_and_proc_stat_cpu_delta() {
        assert_eq!(parse_uptime("184321.74 1420991.12\n"), 184_321);

        let stat_t0 = "\
cpu  1000 100 500 8000 400 0 0 0 0 0
cpu0 500 50 250 4000 200 0 0 0 0 0
";
        let stat_t1 = "\
cpu  1250 100 600 8600 450 0 0 0 0 0
cpu0 625 50 300 4300 225 0 0 0 0 0
";
        let s0 = parse_proc_stat_cpu(stat_t0).expect("t0");
        let s1 = parse_proc_stat_cpu(stat_t1).expect("t1");
        assert_eq!(s0.total, 10_000);
        assert_eq!(s0.idle, 8_400);
        assert_eq!(s1.total, 11_000);
        assert_eq!(s1.idle, 9_050);

        // delta_total = 1000, delta_idle = 650, busy = 350 -> 0.35
        let ratio = compute_cpu_usage_ratio(s0, s1);
        assert!((ratio - 0.35).abs() < 1e-6, "got {ratio}");
    }
}
