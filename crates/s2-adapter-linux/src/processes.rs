use crate::memory::read_total_dram_mb;
use s2_engine::S2Error;
use s2_spec::{ProcessRecord, RawProcessAtom};
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcStatusParsed {
    pub name: String,
    pub ppid: u64,
    pub vm_rss_kb: u64,
    pub vm_data_kb: u64,
    pub threads: u32,
}

/// Parses `/proc/[pid]/status` for `Name`, `PPid`, `VmRSS`, `VmData`, and `Threads`.
pub fn parse_proc_pid_status(content: &str) -> Option<ProcStatusParsed> {
    let mut name: Option<String> = None;
    let mut ppid: u64 = 0;
    let mut vm_rss_kb: u64 = 0;
    let mut vm_data_kb: u64 = 0;
    let mut threads: u32 = 1;

    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let val = rest.trim();
        match key.trim() {
            "Name" => name = Some(val.to_owned()),
            "PPid" => {
                if let Ok(v) = val.parse::<u64>() {
                    ppid = v;
                }
            }
            "VmRSS" => {
                if let Some(v) = val.split_whitespace().next().and_then(|s| s.parse().ok()) {
                    vm_rss_kb = v;
                }
            }
            "VmData" => {
                if let Some(v) = val.split_whitespace().next().and_then(|s| s.parse().ok()) {
                    vm_data_kb = v;
                }
            }
            "Threads" => {
                if let Ok(v) = val.parse::<u32>() {
                    threads = v;
                }
            }
            _ => {}
        }
    }

    Some(ProcStatusParsed {
        name: name?,
        ppid,
        vm_rss_kb,
        vm_data_kb,
        threads,
    })
}

pub fn process_record_from_status(
    pid: u64,
    parsed: ProcStatusParsed,
    exe_path: String,
    host_total_dram_mb: u64,
) -> ProcessRecord {
    ProcessRecord::from_atom(RawProcessAtom {
        pid,
        parent_pid: parsed.ppid,
        name: parsed.name,
        working_set_mb: parsed.vm_rss_kb / 1024,
        private_mb: parsed.vm_data_kb / 1024,
        threads: parsed.threads,
        exe_path,
        host_total_dram_mb,
    })
}

/// Scans `/proc` (or a test fixture directory) for live process rows.
pub fn scan_proc_processes(
    proc_root: &Path,
    host_total_dram_mb: u64,
) -> Result<Vec<ProcessRecord>, S2Error> {
    let entries = fs::read_dir(proc_root)
        .map_err(|e| S2Error::Adapter(format!("failed to read {}: {e}", proc_root.display())))?;

    let mut procs = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let pid_str = fname.to_string_lossy();
        let Ok(pid) = pid_str.parse::<u64>() else {
            continue;
        };

        let proc_dir = entry.path();
        let Ok(status_raw) = fs::read_to_string(proc_dir.join("status")) else {
            continue;
        };
        let Some(parsed) = parse_proc_pid_status(&status_raw) else {
            continue;
        };

        let exe_path = fs::read_link(proc_dir.join("exe"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        procs.push(process_record_from_status(
            pid,
            parsed,
            exe_path,
            host_total_dram_mb,
        ));
    }

    procs.sort_by_key(|p| p.id);
    Ok(procs)
}

pub fn read_processes() -> Result<Vec<ProcessRecord>, S2Error> {
    let dram_mb = read_total_dram_mb();
    scan_proc_processes(Path::new("/proc"), dram_mb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::ProcessStatus;

    #[test]
    fn parses_proc_pid_status_and_computes_memory_share() {
        let status = "\
Name:\tpostgres
Umask:\t0077
State:\tS (sleeping)
Tgid:\t1842
Pid:\t1842
PPid:\t1
VmPeak:\t1200000 kB
VmSize:\t1048576 kB
VmRSS:\t 524288 kB
VmData:\t 262144 kB
Threads:\t6
";
        let parsed = parse_proc_pid_status(status).expect("parsed");
        assert_eq!(parsed.name, "postgres");
        assert_eq!(parsed.ppid, 1);
        assert_eq!(parsed.vm_rss_kb, 524_288);
        assert_eq!(parsed.vm_data_kb, 262_144);
        assert_eq!(parsed.threads, 6);

        let rec = process_record_from_status(
            1842,
            parsed,
            "/usr/bin/postgres".to_owned(),
            16_384,
        );
        assert_eq!(rec.id, 1842);
        assert_eq!(rec.parent_pid, 1);
        assert_eq!(rec.status, ProcessStatus::running);
        assert_eq!(rec.working_set_mb, 512);
        assert_eq!(rec.private_mb, 256);
        assert_eq!(rec.threads, 6);
        assert!((rec.memory_share - 0.0313).abs() < 1e-4);
    }
}
