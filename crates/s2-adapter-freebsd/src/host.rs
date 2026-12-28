use crate::cmd::{CMD_TIMEOUT, run_cmd_capture};
use crate::identity::normalize_freebsd_arch;
use s2_engine::{HostFacts, S2Error};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const HOST_SYSCTL_OIDS: &[&str] = &[
    "kern.ostype",
    "kern.osrelease",
    "kern.hostname",
    "hw.machine",
    "hw.model",
    "hw.ncpu",
    "hw.physmem",
    "kern.boottime",
    "kern.cp_time",
    "vm.loadavg",
];

/// Aggregate 5-bucket CPU ticks from FreeBSD `kern.cp_time` (`user nice sys intr idle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuTimeSample {
    pub user: u64,
    pub nice: u64,
    pub sys: u64,
    pub intr: u64,
    pub idle: u64,
}

impl CpuTimeSample {
    pub fn total(self) -> u64 {
        self.user
            .saturating_add(self.nice)
            .saturating_add(self.sys)
            .saturating_add(self.intr)
            .saturating_add(self.idle)
    }
}

/// Parses `sysctl` `key: value` lines into a lookup map, preserving colons inside values.
pub fn parse_sysctl_kv(output: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let k = key.trim();
        if !k.is_empty() {
            map.insert(k.to_owned(), val.trim().to_owned());
        }
    }
    map
}

/// Parses FreeBSD `kern.cp_time` (`user nice sys intr idle`).
pub fn parse_cp_time(raw: &str) -> Option<CpuTimeSample> {
    let mut nums = raw
        .split_whitespace()
        .filter_map(|tok| tok.parse::<u64>().ok());
    Some(CpuTimeSample {
        user: nums.next()?,
        nice: nums.next()?,
        sys: nums.next()?,
        intr: nums.next()?,
        idle: nums.next()?,
    })
}

/// Computes normalized `0.0..=1.0` CPU utilization ratio across two `kern.cp_time` snapshots.
pub fn compute_cpu_usage_ratio(prev: CpuTimeSample, curr: CpuTimeSample) -> f64 {
    let delta_total = curr.total().saturating_sub(prev.total());
    if delta_total == 0 {
        return 0.0;
    }
    let delta_idle = curr.idle.saturating_sub(prev.idle);
    let busy = delta_total.saturating_sub(delta_idle);
    let ratio = (busy as f64 / delta_total as f64).clamp(0.0, 1.0);
    (ratio * 10_000.0).round() / 10_000.0
}

/// Parses Unix seconds from FreeBSD `kern.boottime`:
/// `{ sec = 1797886912, usec = 414269 } Mon Dec 21 16:01:52 2026`.
pub fn parse_boottime_sec(raw: &str) -> Option<u64> {
    if let Some(idx) = raw.find("sec") {
        let after = &raw[idx + 3..];
        let after_eq = after.split_once('=')?.1.trim_start();
        let digits: String = after_eq
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(sec) = digits.parse::<u64>() {
            return Some(sec);
        }
    }
    raw.split_whitespace()
        .next()
        .and_then(|s| s.parse::<u64>().ok())
}

/// Parses FreeBSD `vm.loadavg` (`{ 0.14 0.12 0.23 }`) into `(1m, 5m, 15m)` averages.
pub fn parse_loadavg(raw: &str) -> Option<(f64, f64, f64)> {
    let cleaned = raw.trim().trim_matches(['{', '}']).trim();
    let mut vals = cleaned.split_whitespace().filter_map(|tok| {
        tok.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
    });
    Some((vals.next()?, vals.next()?, vals.next()?))
}

/// Computes normalized `0.0..=1.0` CPU load fallback from 1-minute loadavg / logical CPUs.
pub fn loadavg_fallback_ratio(loadavg_1m: f64, ncpu: u32) -> f64 {
    if !loadavg_1m.is_finite() || loadavg_1m < 0.0 {
        return 0.0;
    }
    let denom = f64::from(ncpu.max(1));
    let ratio = (loadavg_1m / denom).clamp(0.0, 1.0);
    (ratio * 10_000.0).round() / 10_000.0
}

/// Pure parser converting batched `sysctl` output into [`HostFacts`] and the latest [`CpuTimeSample`].
pub fn parse_host_facts(
    output: &str,
    now_unix_secs: u64,
    prev_cpu: Option<CpuTimeSample>,
) -> Result<(HostFacts, Option<CpuTimeSample>), S2Error> {
    let kv = parse_sysctl_kv(output);
    if kv.is_empty() {
        return Err(S2Error::Adapter(
            "empty or unparseable output from FreeBSD `sysctl` host query".to_owned(),
        ));
    }

    let ostype = kv
        .get("kern.ostype")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "FreeBSD".to_owned());
    let osrelease = kv
        .get("kern.osrelease")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "unknown".to_owned());
    let os_version = if osrelease
        .to_ascii_lowercase()
        .starts_with(&ostype.to_ascii_lowercase())
    {
        osrelease.clone()
    } else if osrelease == "unknown" {
        ostype.clone()
    } else {
        format!("{ostype} {osrelease}")
    };

    let hostname = kv
        .get("kern.hostname")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "freebsd".to_owned());
    let arch = kv
        .get("hw.machine")
        .map(|m| normalize_freebsd_arch(m))
        .unwrap_or_else(|| normalize_freebsd_arch(std::env::consts::ARCH));
    let cpu_brand = kv
        .get("hw.model")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "Unknown CPU".to_owned());
    let logical_cpus = kv
        .get("hw.ncpu")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1);
    let physical_cores = kv
        .get("kern.smp.cores")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(logical_cpus);

    let boottime_sec = kv
        .get("kern.boottime")
        .and_then(|s| parse_boottime_sec(s))
        .unwrap_or(now_unix_secs);
    let uptime_secs = now_unix_secs.saturating_sub(boottime_sec);

    let curr_cpu = kv.get("kern.cp_time").and_then(|s| parse_cp_time(s));
    let loadavg_1m = kv
        .get("vm.loadavg")
        .and_then(|s| parse_loadavg(s))
        .map(|(l1, _, _)| l1)
        .unwrap_or(0.0);

    let cpu_usage_ratio = match (prev_cpu, curr_cpu) {
        (Some(prev), Some(curr)) if curr.total() > prev.total() => {
            compute_cpu_usage_ratio(prev, curr)
        }
        _ => loadavg_fallback_ratio(loadavg_1m, logical_cpus),
    };

    Ok((
        HostFacts {
            hostname,
            os_family: "freebsd".to_owned(),
            os_version,
            kernel_build: osrelease,
            arch,
            cpu_brand,
            physical_cores,
            logical_cpus,
            cpu_usage_ratio,
            uptime_secs,
        },
        curr_cpu,
    ))
}

/// Reads live FreeBSD host facts via a single batched `sysctl` call and updates the cached CPU sample.
pub fn read_host_facts(cpu_sample: &Mutex<Option<CpuTimeSample>>) -> Result<HostFacts, S2Error> {
    let out = run_cmd_capture("sysctl", HOST_SYSCTL_OIDS, CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute host sysctl: {e}")))?;
    if !out.success && out.stdout.is_empty() {
        return Err(S2Error::Adapter(format!(
            "`sysctl` failed: {}",
            out.stderr_string().trim()
        )));
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let prev = match cpu_sample.lock() {
        Ok(guard) => *guard,
        Err(poisoned) => *poisoned.into_inner(),
    };

    let (facts, next_sample) = parse_host_facts(&out.stdout_string(), now_secs, prev)?;

    if let Some(sample) = next_sample {
        let mut guard = match cpu_sample.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = Some(sample);
    }

    Ok(facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREEBSD_15_2_HOST_SYSCTL: &str = "\
kern.ostype: FreeBSD
kern.osrelease: 15.2-RELEASE
kern.hostname: bsd-node-01
hw.machine: amd64
hw.model: Intel(R) Pentium(R) Silver J5005 CPU @ 1.50GHz
hw.ncpu: 4
hw.physmem: 8355758080
kern.boottime: { sec = 1797886912, usec = 414269 } Mon Dec 21 16:01:52 2026
kern.cp_time: 581651 0 40885 1277 2173019
vm.loadavg: { 0.14 0.12 0.23 }
";

    #[test]
    fn parses_freebsd_15_2_host_sysctl_first_and_second_sample() {
        let now = 1_797_886_912 + 7_200;
        let (facts, sample1) =
            parse_host_facts(FREEBSD_15_2_HOST_SYSCTL, now, None).expect("parse host facts");

        assert_eq!(facts.hostname, "bsd-node-01");
        assert_eq!(facts.os_family, "freebsd");
        assert_eq!(facts.os_version, "FreeBSD 15.2-RELEASE");
        assert_eq!(facts.kernel_build, "15.2-RELEASE");
        assert_eq!(facts.arch, "x86_64");
        assert_eq!(
            facts.cpu_brand,
            "Intel(R) Pentium(R) Silver J5005 CPU @ 1.50GHz"
        );
        assert_eq!(facts.physical_cores, 4);
        assert_eq!(facts.logical_cpus, 4);
        assert_eq!(facts.uptime_secs, 7_200);
        // First sample falls back to loadavg_1m / ncpu = 0.14 / 4 = 0.035
        assert!((facts.cpu_usage_ratio - 0.035).abs() < 1e-6);

        let s1 = sample1.expect("cp_time parsed");
        assert_eq!(s1.user, 581_651);
        assert_eq!(s1.nice, 0);
        assert_eq!(s1.sys, 40_885);
        assert_eq!(s1.intr, 1_277);
        assert_eq!(s1.idle, 2_173_019);

        // Second sample: +200 user, +50 sys, +750 idle => 250 / 1000 = 0.25
        let second_sysctl = FREEBSD_15_2_HOST_SYSCTL.replace(
            "kern.cp_time: 581651 0 40885 1277 2173019",
            "kern.cp_time: 581851 0 40935 1277 2173769",
        );
        let (facts2, _) =
            parse_host_facts(&second_sysctl, now + 5, Some(s1)).expect("second sample");
        assert!((facts2.cpu_usage_ratio - 0.25).abs() < 1e-6);
    }

    #[test]
    fn clamps_high_loadavg_fallback_to_unit_interval() {
        assert_eq!(loadavg_fallback_ratio(8.0, 4), 1.0);
        assert_eq!(loadavg_fallback_ratio(0.0, 4), 0.0);
        assert_eq!(loadavg_fallback_ratio(-1.0, 4), 0.0);
    }
}
