use crate::cmd::{CMD_TIMEOUT, run_cmd_capture};
use crate::memory::read_total_dram_mb;
use s2_engine::S2Error;
use s2_spec::{ProcessRecord, RawProcessAtom};

/// Parses FreeBSD `ps -axo pid,ppid,nlwp,rss,vsz,pcpu,comm` output into S² [`ProcessRecord`]s.
///
/// FreeBSD `rss` and `vsz` are reported in KiB; `pid 0` is `kernel` and `pid 11` is `idle`.
pub fn parse_ps_output(output: &str, host_total_dram_mb: u64) -> Vec<ProcessRecord> {
    let mut procs = Vec::new();

    for line in output.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 7 {
            continue;
        }
        let Ok(pid) = parts[0].parse::<u64>() else {
            continue;
        };
        let ppid = parts[1].parse::<u64>().unwrap_or(0);
        let threads = parts[2].parse::<u32>().unwrap_or(1).max(1);
        let rss_kb = parts[3].parse::<u64>().unwrap_or(0);
        let vsz_kb = parts[4].parse::<u64>().unwrap_or(0);
        // parts[5] is `%CPU` (kept for ps column alignment)
        let comm = parts[6..].join(" ");
        let name = comm.trim().to_owned();
        if name.is_empty() {
            continue;
        }

        procs.push(ProcessRecord::from_atom(RawProcessAtom {
            pid,
            parent_pid: ppid,
            name: name.clone(),
            working_set_mb: rss_kb / 1024,
            private_mb: vsz_kb / 1024,
            threads,
            exe_path: name,
            host_total_dram_mb,
        }));
    }

    procs.sort_by_key(|p| p.id);
    procs
}

/// Reads live FreeBSD processes via `ps -axo pid,ppid,nlwp,rss,vsz,pcpu,comm`.
pub fn read_processes() -> Result<Vec<ProcessRecord>, S2Error> {
    let out = run_cmd_capture(
        "ps",
        &["-axo", "pid,ppid,nlwp,rss,vsz,pcpu,comm"],
        CMD_TIMEOUT,
    )
    .map_err(|e| S2Error::Adapter(format!("failed to execute `ps`: {e}")))?;

    if !out.success && out.stdout.is_empty() {
        return Err(S2Error::Adapter(format!(
            "`ps` failed: {}",
            out.stderr_string().trim()
        )));
    }

    let dram_mb = read_total_dram_mb();
    Ok(parse_ps_output(&out.stdout_string(), dram_mb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::ProcessStatus;

    const FREEBSD_PS_FIXTURE: &str = "\
  PID  PPID NLWP    RSS     VSZ %CPU COMMAND
    0     0   42    672       0  0.0 kernel
    1     0    1   1240   12104  0.0 init
   11     0    4     64       0 392.4 idle
 2753     1    1  10240   24576  0.0 sshd
18729     1   12 262144  524288  0.5 koi
";

    #[test]
    fn parses_freebsd_ps_and_computes_memory_share() {
        let procs = parse_ps_output(FREEBSD_PS_FIXTURE, 8_192);
        assert_eq!(procs.len(), 5);

        let kernel = procs.iter().find(|p| p.id == 0).expect("pid 0");
        assert_eq!(kernel.name, "kernel");
        assert_eq!(kernel.status, ProcessStatus::system_idle);
        assert_eq!(kernel.threads, 42);

        let idle = procs.iter().find(|p| p.id == 11).expect("pid 11");
        assert_eq!(idle.name, "idle");
        assert_eq!(idle.threads, 4);

        let koi = procs.iter().find(|p| p.id == 18_729).expect("koi");
        assert_eq!(koi.name, "koi");
        assert_eq!(koi.parent_pid, 1);
        assert_eq!(koi.threads, 12);
        assert_eq!(koi.working_set_mb, 256);
        assert_eq!(koi.private_mb, 512);
        // 256 / 8192 = 0.03125 -> rounded to 4 decimals = 0.0313
        assert!((koi.memory_share - 0.0313).abs() < 1e-4);
    }
}
