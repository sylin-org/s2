use crate::devices::{extract_last_pci_addr, pci_vendor_name};
use s2_engine::S2Error;
use s2_spec::{MemoryEvidence, MemoryMeasurementKind, MemoryMedium, MemoryPool, RawMemoryPoolAtom};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemInfoParsed {
    pub mem_total_kb: u64,
    pub mem_available_kb: u64,
    pub saw_mem_available: bool,
    pub mem_free_kb: u64,
    pub buffers_kb: u64,
    pub cached_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
    pub committed_as_kb: Option<u64>,
    pub commit_limit_kb: Option<u64>,
    pub overcommit_mode: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrmVramRaw {
    pub card_index: usize,
    pub adapter_name: String,
    pub vram_total_bytes: Option<u64>,
    pub vram_used_bytes: Option<u64>,
    pub gtt_total_bytes: Option<u64>,
    pub gtt_used_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NvidiaGpuInfo {
    pub index: usize,
    pub name: String,
    pub total_mb: u64,
    pub used_mb: Option<u64>,
    pub free_mb: Option<u64>,
    pub pci_bus_id: String,
    pub utilization: Option<u8>,
}

/// Normalizes a PCI bus ID (e.g. `nvidia-smi`'s `00000000:01:00.0`) into Linux sysfs's
/// canonical 4-hex-digit lowercase domain format (`0000:01:00.0`).
pub fn normalize_pci_bus_id(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() == 3 {
        let domain = parts[0];
        let norm_domain = if domain.len() > 4 {
            &domain[domain.len() - 4..]
        } else {
            domain
        };
        return format!("{norm_domain:0>4}:{}:{}", parts[1], parts[2]);
    }
    trimmed
}

fn parse_mb_field(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if let Ok(v) = trimmed.parse::<u64>() {
        return Some(v);
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.round() as u64)
}

/// Parses CSV lines from:
/// `nvidia-smi --query-gpu=name,memory.total,memory.used,memory.free,pci.bus_id --format=csv,noheader,nounits`
pub fn parse_nvidia_smi_csv(output: &str) -> Vec<NvidiaGpuInfo> {
    parse_nvidia_rows(output, false)
}

pub(crate) fn parse_nvidia_rows(output: &str, with_utilization: bool) -> Vec<NvidiaGpuInfo> {
    let mut gpus = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Split from the right so a GPU model name containing a comma still parses cleanly.
        let mut rev_fields = trimmed.rsplitn(5, ',');
        let (Some(pci_raw), Some(free_raw), Some(used_raw), Some(total_raw), Some(name_raw)) = (
            rev_fields.next(),
            rev_fields.next(),
            rev_fields.next(),
            rev_fields.next(),
            rev_fields.next(),
        ) else {
            continue;
        };

        let (name, utilization) = if with_utilization {
            let Some((value, name)) = name_raw.split_once(',') else {
                continue;
            };
            (
                name.trim(),
                value.trim().parse::<u8>().ok().filter(|v| *v <= 100),
            )
        } else {
            (name_raw.trim(), None)
        };
        let Some(total_mb) = parse_mb_field(total_raw) else {
            continue;
        };
        let used_mb = parse_mb_field(used_raw);
        let free_mb = parse_mb_field(free_raw);
        let pci_bus_id = normalize_pci_bus_id(pci_raw);
        if name.is_empty() || pci_bus_id.is_empty() {
            continue;
        }

        let index = gpus.len();
        gpus.push(NvidiaGpuInfo {
            index,
            name: name.to_owned(),
            total_mb,
            used_mb,
            free_mb,
            pci_bus_id,
            utilization,
        });
    }
    gpus
}

/// Returns `true` only if `<sys_root>/bus/pci/devices/*` contains a PCI device with NVIDIA
/// vendor ID `0x10de`, allowing non-NVIDIA hosts to skip spawning `nvidia-smi` completely.
pub fn has_nvidia_pci_device(sys_root: &Path) -> bool {
    let pci_root = sys_root.join("bus").join("pci").join("devices");
    let Ok(entries) = fs::read_dir(&pci_root) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Some(vendor) = read_trimmed_file(&entry.path().join("vendor")) {
            let norm = vendor.trim_start_matches("0x").trim_start_matches("0X");
            if norm.eq_ignore_ascii_case("10de") {
                return true;
            }
        }
    }
    false
}

/// Queries proprietary NVIDIA GPUs via `nvidia-smi`, strictly gated on a `0x10de` PCI device
/// existing under `sys_root` so non-NVIDIA hosts incur zero subprocess overhead.
pub fn query_nvidia_smi_gpus(sys_root: &Path) -> Vec<NvidiaGpuInfo> {
    if !has_nvidia_pci_device(sys_root) {
        return Vec::new();
    }
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=utilization.gpu,name,memory.total,memory.used,memory.free,pci.bus_id",
        "--format=csv,noheader,nounits",
    ]);
    crate::command::run_prepared_capture_bounded(
        cmd,
        "nvidia-smi",
        crate::command::PROBE_TIMEOUT,
        64 * 1024,
    )
    .ok()
    .filter(|o| o.success)
    .map(|o| parse_nvidia_rows(&String::from_utf8_lossy(&o.stdout), true))
    .unwrap_or_default()
}

/// Reserve DRM numbers first, including cards from other vendors. A
/// headless CUDA device's enumeration index may already belong to an iGPU.
pub(crate) fn nvidia_indices(
    gpus: &[NvidiaGpuInfo],
    mut drm: HashMap<String, usize>,
) -> HashMap<String, usize> {
    let mut reserved: HashSet<_> = drm.values().copied().collect();
    let mut next = 0;
    for gpu in gpus {
        drm.entry(gpu.pci_bus_id.clone()).or_insert_with(|| {
            if reserved.insert(gpu.index) {
                return gpu.index;
            }
            while !reserved.insert(next) {
                next += 1;
            }
            next
        });
    }
    drm
}

/// Synthesizes `vram-gpu-*` `MemoryPool` rows from parsed `nvidia-smi` GPU telemetry,
/// preserving reported free memory, driver/firmware reservations, and honest `capacity_only`
/// provenance when counters are `[N/A]`.
pub fn memory_pools_from_nvidia(gpus: &[NvidiaGpuInfo]) -> Vec<MemoryPool> {
    memory_pools_from_nvidia_with_context(gpus, &HashMap::new(), &HashSet::new())
}

fn memory_pools_from_nvidia_with_context(
    gpus: &[NvidiaGpuInfo],
    drm_card_by_pci: &HashMap<String, usize>,
    existing_vram_ids: &HashSet<String>,
) -> Vec<MemoryPool> {
    let mut pools = Vec::new();
    let mut emitted_ids = existing_vram_ids.clone();
    let indices = nvidia_indices(gpus, drm_card_by_pci.clone());

    for gpu in gpus {
        if gpu.total_mb == 0 {
            continue;
        }
        let idx = indices[&gpu.pci_bus_id];
        let id = format!("vram-gpu-{idx}");
        if !emitted_ids.insert(id.clone()) {
            continue;
        }

        let (used_mb, available_mb, evidence) = match (gpu.used_mb, gpu.free_mb) {
            (Some(used_raw), Some(free_raw)) => {
                let used = used_raw.min(gpu.total_mb);
                let available = free_raw.min(gpu.total_mb);
                let reserved = gpu
                    .total_mb
                    .checked_sub(used_raw.saturating_add(free_raw))
                    .filter(|&r| r > 0);
                (
                    used,
                    available,
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:nvidia-smi".to_owned(),
                        reported_free_mb: Some(available),
                        reserved_mb: reserved,
                        os_budget_mb: None,
                    },
                )
            }
            (None, Some(free_raw)) => {
                let available = free_raw.min(gpu.total_mb);
                let used = gpu.total_mb.saturating_sub(available);
                (
                    used,
                    available,
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:nvidia-smi".to_owned(),
                        reported_free_mb: Some(available),
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                )
            }
            (Some(used_raw), None) => {
                let used = used_raw.min(gpu.total_mb);
                let available = gpu.total_mb.saturating_sub(used);
                (
                    used,
                    available,
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::computed_from_usage,
                        measurement_source: "linux:nvidia-smi".to_owned(),
                        reported_free_mb: None,
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                )
            }
            (None, None) => (
                0,
                0,
                MemoryEvidence {
                    measurement_kind: MemoryMeasurementKind::capacity_only,
                    measurement_source: "linux:nvidia-smi".to_owned(),
                    reported_free_mb: None,
                    reserved_mb: None,
                    os_budget_mb: None,
                },
            ),
        };

        pools.push(MemoryPool::from_measured(
            RawMemoryPoolAtom {
                id,
                name: format!("{} Dedicated VRAM", gpu.name),
                medium: MemoryMedium::vram,
                adapter: gpu.name.clone(),
                total_mb: gpu.total_mb,
                used_mb,
                available_mb,
            },
            evidence,
        ));
    }

    pools
}

fn scan_drm_card_index_by_pci(sys_root: &Path) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    let drm_dir = sys_root.join("class").join("drm");
    let Ok(entries) = fs::read_dir(&drm_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let name = fname.to_string_lossy();
        let Some(idx_str) = name.strip_prefix("card") else {
            continue;
        };
        if idx_str.is_empty() || !idx_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(card_idx) = idx_str.parse::<usize>() else {
            continue;
        };
        let dev_path = entry.path().join("device");
        let pci_addr = fs::canonicalize(&dev_path)
            .ok()
            .and_then(|p| p.to_str().and_then(extract_last_pci_addr))
            .or_else(|| {
                fs::read_link(&dev_path)
                    .ok()
                    .and_then(|p| p.to_str().and_then(extract_last_pci_addr))
            });
        if let Some(addr) = pci_addr {
            map.insert(normalize_pci_bus_id(&addr), card_idx);
        }
    }
    map
}

/// Parses `/proc/meminfo` into structured KiB counters.
pub fn parse_proc_meminfo(content: &str) -> MemInfoParsed {
    let mut parsed = MemInfoParsed::default();

    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(val) = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
        else {
            continue;
        };
        match key.trim() {
            "MemTotal" => parsed.mem_total_kb = val,
            "MemAvailable" => {
                parsed.mem_available_kb = val;
                parsed.saw_mem_available = true;
            }
            "MemFree" => parsed.mem_free_kb = val,
            "Buffers" => parsed.buffers_kb = val,
            "Cached" => parsed.cached_kb = val,
            "SwapTotal" => parsed.swap_total_kb = val,
            "SwapFree" => parsed.swap_free_kb = val,
            "Committed_AS" => parsed.committed_as_kb = Some(val),
            "CommitLimit" => parsed.commit_limit_kb = Some(val),
            _ => {}
        }
    }

    if !parsed.saw_mem_available {
        parsed.mem_available_kb = parsed
            .mem_free_kb
            .saturating_add(parsed.buffers_kb)
            .saturating_add(parsed.cached_kb)
            .min(parsed.mem_total_kb);
    }

    parsed
}

/// Synthesizes `dram-system` and `commit-system` `MemoryPool` rows from parsed `/proc/meminfo`.
pub fn memory_pools_from_meminfo(parsed: &MemInfoParsed) -> Vec<MemoryPool> {
    let mut pools = Vec::new();

    if parsed.mem_total_kb > 0 {
        let total_mb = parsed.mem_total_kb / 1024;
        let available_mb = parsed.mem_available_kb.min(parsed.mem_total_kb) / 1024;
        let used_mb = total_mb.saturating_sub(available_mb);
        let (measurement_kind, reported_free_mb) = if parsed.saw_mem_available {
            (MemoryMeasurementKind::direct_free, Some(available_mb))
        } else {
            (MemoryMeasurementKind::computed_from_usage, None)
        };
        pools.push(MemoryPool::from_measured(
            RawMemoryPoolAtom {
                id: "dram-system".to_owned(),
                name: "System Physical DRAM".to_owned(),
                medium: MemoryMedium::dram,
                adapter: "system".to_owned(),
                total_mb,
                used_mb,
                available_mb,
            },
            MemoryEvidence {
                measurement_kind,
                measurement_source: "linux:proc_meminfo".to_owned(),
                reported_free_mb,
                reserved_mb: None,
                os_budget_mb: None,
            },
        ));
    }

    if let (Some(limit_kb), Some(committed_kb)) = (
        parsed.commit_limit_kb.filter(|limit| *limit >= 1024),
        parsed.committed_as_kb,
    ) {
        // Only strict overcommit mode enforces CommitLimit. In the other modes
        // Committed_AS may exceed it even with abundant physical memory.
        let strict = parsed.overcommit_mode == Some(2);
        let total_mb = limit_kb / 1024;
        let used_mb = committed_kb / 1024;
        pools.push(MemoryPool::from_measured(
            RawMemoryPoolAtom {
                id: "commit-system".to_owned(),
                name: "Kernel Virtual Memory Commit".to_owned(),
                medium: MemoryMedium::commit,
                adapter: "system".to_owned(),
                total_mb,
                used_mb,
                available_mb: total_mb.saturating_sub(used_mb),
            },
            MemoryEvidence {
                measurement_kind: if strict {
                    MemoryMeasurementKind::computed_from_usage
                } else {
                    MemoryMeasurementKind::accounting_only
                },
                measurement_source: match parsed.overcommit_mode {
                    Some(0) => "linux:proc_meminfo_commit_heuristic",
                    Some(1) => "linux:proc_meminfo_commit_always",
                    Some(2) => "linux:proc_meminfo_commit",
                    _ => "linux:proc_meminfo_commit_unknown",
                }
                .to_owned(),
                ..MemoryEvidence::default()
            },
        ));
    }

    pools
}

/// Synthesizes `vram-gpu-*` and `shared-gpu-*` pools from DRM sysfs GPU memory counters.
pub fn memory_pools_from_drm(cards: &[DrmVramRaw]) -> Vec<MemoryPool> {
    const MIB: u64 = 1024 * 1024;
    let mut pools = Vec::new();

    for card in cards {
        if let Some(total_bytes) = card.vram_total_bytes.filter(|&b| b > 0) {
            let total_mb = total_bytes / MIB;
            let (used_mb, available_mb, measurement_kind) = match card.vram_used_bytes {
                Some(used_bytes) => {
                    let used = (used_bytes / MIB).min(total_mb);
                    (
                        used,
                        total_mb.saturating_sub(used),
                        MemoryMeasurementKind::computed_from_usage,
                    )
                }
                None => (0, 0, MemoryMeasurementKind::capacity_only),
            };
            pools.push(MemoryPool::from_measured(
                RawMemoryPoolAtom {
                    id: format!("vram-gpu-{}", card.card_index),
                    name: format!("{} Dedicated VRAM", card.adapter_name),
                    medium: MemoryMedium::vram,
                    adapter: card.adapter_name.clone(),
                    total_mb,
                    used_mb,
                    available_mb,
                },
                MemoryEvidence {
                    measurement_kind,
                    measurement_source: "linux:drm_sysfs".to_owned(),
                    reported_free_mb: None,
                    reserved_mb: None,
                    os_budget_mb: None,
                },
            ));
        }

        if let Some(total_bytes) = card.gtt_total_bytes.filter(|&b| b > 0) {
            let total_mb = total_bytes / MIB;
            let (used_mb, available_mb, measurement_kind) = match card.gtt_used_bytes {
                Some(used_bytes) => {
                    let used = (used_bytes / MIB).min(total_mb);
                    (
                        used,
                        total_mb.saturating_sub(used),
                        MemoryMeasurementKind::computed_from_usage,
                    )
                }
                None => (0, 0, MemoryMeasurementKind::capacity_only),
            };
            pools.push(MemoryPool::from_measured(
                RawMemoryPoolAtom {
                    id: format!("shared-gpu-{}", card.card_index),
                    name: format!("{} Shared GTT Aperture", card.adapter_name),
                    medium: MemoryMedium::shared_gpu,
                    adapter: card.adapter_name.clone(),
                    total_mb,
                    used_mb,
                    available_mb,
                },
                MemoryEvidence {
                    measurement_kind,
                    measurement_source: "linux:drm_sysfs".to_owned(),
                    reported_free_mb: None,
                    reserved_mb: None,
                    os_budget_mb: None,
                },
            ));
        }
    }

    pools
}

fn read_u64_file(path: &Path) -> Option<u64> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn read_trimmed_file(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Scans `/sys/class/drm/card*/device/` (or a test fixture directory) for AMD/Intel GPU VRAM & GTT.
pub fn scan_drm_vram_cards(drm_root: &Path) -> Vec<DrmVramRaw> {
    let Ok(entries) = fs::read_dir(drm_root) else {
        return Vec::new();
    };

    let mut cards = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let name = fname.to_string_lossy();
        let Some(idx_str) = name.strip_prefix("card") else {
            continue;
        };
        if idx_str.is_empty() || !idx_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(card_index) = idx_str.parse::<usize>() else {
            continue;
        };

        let dev_dir = entry.path().join("device");
        if !dev_dir.exists() {
            continue;
        }

        // AMD amdgpu exposes mem_info_vram_total/used and mem_info_gtt_total/used.
        // Intel discrete (i915/xe) may expose lmem_total_bytes / lmem_avail_bytes.
        let vram_total_bytes = read_u64_file(&dev_dir.join("mem_info_vram_total"))
            .or_else(|| read_u64_file(&dev_dir.join("lmem_total_bytes")));
        let vram_used_bytes =
            read_u64_file(&dev_dir.join("mem_info_vram_used")).or_else(|| {
                match (
                    vram_total_bytes,
                    read_u64_file(&dev_dir.join("lmem_avail_bytes")),
                ) {
                    (Some(tot), Some(avail)) => Some(tot.saturating_sub(avail)),
                    _ => None,
                }
            });
        let gtt_total_bytes = read_u64_file(&dev_dir.join("mem_info_gtt_total"));
        let gtt_used_bytes = read_u64_file(&dev_dir.join("mem_info_gtt_used"));

        if vram_total_bytes.is_none() && gtt_total_bytes.is_none() {
            continue;
        }

        let vendor = read_trimmed_file(&dev_dir.join("vendor"))
            .map(|v| pci_vendor_name(&v))
            .unwrap_or_else(|| "GPU".to_owned());
        let device_hex = read_trimmed_file(&dev_dir.join("device")).unwrap_or_default();
        let product = read_trimmed_file(&dev_dir.join("product_name"));
        let adapter_name = match product {
            Some(p) => p,
            None if !device_hex.is_empty() => format!("{vendor} GPU ({device_hex})"),
            None => format!("{vendor} GPU #{card_index}"),
        };

        cards.push(DrmVramRaw {
            card_index,
            adapter_name,
            vram_total_bytes,
            vram_used_bytes,
            gtt_total_bytes,
            gtt_used_bytes,
        });
    }

    cards.sort_by_key(|c| c.card_index);
    cards
}

/// Reads total physical DRAM in MiB from `/proc/meminfo` (used for process `memory_share`).
pub fn read_total_dram_mb() -> u64 {
    fs::read_to_string("/proc/meminfo")
        .ok()
        .map(|s| parse_proc_meminfo(&s).mem_total_kb / 1024)
        .unwrap_or(0)
}

/// Reads all Linux memory pools (`/proc/meminfo`, `/sys/class/drm`, and gated `nvidia-smi`).
pub fn read_memory_pools() -> Result<Vec<MemoryPool>, S2Error> {
    let meminfo_raw = fs::read_to_string("/proc/meminfo")
        .map_err(|e| S2Error::Adapter(format!("failed to read /proc/meminfo: {e}")))?;
    let mut parsed = parse_proc_meminfo(&meminfo_raw);
    parsed.overcommit_mode = fs::read_to_string("/proc/sys/vm/overcommit_memory")
        .ok()
        .and_then(|mode| mode.trim().parse().ok());
    let mut pools = memory_pools_from_meminfo(&parsed);

    let sys_root = Path::new("/sys");
    let drm_cards = scan_drm_vram_cards(&sys_root.join("class").join("drm"));
    let drm_pools = memory_pools_from_drm(&drm_cards);
    let existing_vram_ids: HashSet<String> = drm_pools
        .iter()
        .filter(|p| p.medium == MemoryMedium::vram)
        .map(|p| p.id.clone())
        .collect();
    pools.extend(drm_pools);

    let nvidia_gpus = query_nvidia_smi_gpus(sys_root);
    if !nvidia_gpus.is_empty() {
        let drm_card_by_pci = scan_drm_card_index_by_pci(sys_root);
        pools.extend(memory_pools_from_nvidia_with_context(
            &nvidia_gpus,
            &drm_card_by_pci,
            &existing_vram_ids,
        ));
    }

    Ok(pools)
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::PressureLevel;

    #[test]
    fn parses_proc_meminfo_and_synthesizes_dram_and_commit() {
        let meminfo = "\
MemTotal:       33554432 kB
MemFree:         8388608 kB
MemAvailable:   20971520 kB
Buffers:          524288 kB
Cached:         10485760 kB
SwapTotal:       8388608 kB
SwapFree:        8388608 kB
CommitLimit:    25165824 kB
Committed_AS:   12582912 kB
";
        let mut parsed = parse_proc_meminfo(meminfo);
        parsed.overcommit_mode = Some(2);
        assert_eq!(parsed.mem_total_kb, 33_554_432);
        assert_eq!(parsed.mem_available_kb, 20_971_520);
        assert_eq!(parsed.commit_limit_kb, Some(25_165_824));
        assert_eq!(parsed.committed_as_kb, Some(12_582_912));

        let pools = memory_pools_from_meminfo(&parsed);
        assert_eq!(pools.len(), 2);

        let dram = &pools[0];
        assert_eq!(dram.id, "dram-system");
        assert_eq!(dram.medium, MemoryMedium::dram);
        assert_eq!(dram.total_mb, 32_768);
        assert_eq!(dram.available_mb, 20_480);
        assert_eq!(dram.used_mb, 12_288);
        assert_eq!(dram.measurement_kind, MemoryMeasurementKind::direct_free);
        assert_eq!(dram.measurement_source, "linux:proc_meminfo");
        assert_eq!(dram.reported_free_mb, Some(20_480));
        assert!(dram.available_measured);
        assert!((dram.usage_ratio - 0.375).abs() < 1e-6);
        assert_eq!(dram.pressure, PressureLevel::ok);
        assert!(dram.dedicated);

        let commit = &pools[1];
        assert_eq!(commit.id, "commit-system");
        assert_eq!(commit.medium, MemoryMedium::commit);
        assert_eq!(commit.total_mb, 24_576);
        assert_eq!(commit.used_mb, 12_288);
        assert_eq!(
            commit.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(commit.measurement_source, "linux:proc_meminfo_commit");
        assert_eq!(commit.reported_free_mb, None);
        assert!(commit.available_measured);
        assert!((commit.usage_ratio - 0.5).abs() < 1e-6);
        assert!(!commit.dedicated);
    }

    #[test]
    fn commit_accounting_is_not_allocatable_headroom() {
        let mut parsed = parse_proc_meminfo(
            "MemTotal: 8192000 kB\nMemAvailable: 409600 kB\nCommitLimit: 4096000 kB\nCommitted_AS: 12288000 kB\n",
        );
        for mode in [None, Some(0), Some(1), Some(3)] {
            parsed.overcommit_mode = mode;
            let pools = memory_pools_from_meminfo(&parsed);
            assert!(
                !pools[0].healthy_headroom(),
                "real DRAM pressure still matters"
            );
            let commit = &pools[1];
            assert_eq!(
                commit.measurement_kind,
                MemoryMeasurementKind::accounting_only
            );
            assert_eq!((commit.used_mb, commit.total_mb), (12000, 4000));
            assert!(!commit.available_measured);
            assert_eq!(commit.available_mb, 0);
            assert_eq!(commit.pressure, PressureLevel::ok);
            assert!(commit.healthy_headroom());
        }
        parsed.overcommit_mode = Some(2);
        let pools = memory_pools_from_meminfo(&parsed);
        assert!(pools[1].available_measured);
        assert!(!pools[1].healthy_headroom());
        assert_eq!(pools[1].pressure, PressureLevel::critical);
    }

    #[test]
    fn missing_commit_counters_do_not_turn_swap_into_a_commit_budget() {
        let mut parsed = parse_proc_meminfo(
            "MemTotal: 8192000 kB\nSwapTotal: 4096000 kB\nCommitLimit: 4096000 kB\n",
        );
        parsed.overcommit_mode = Some(2);
        assert_eq!(memory_pools_from_meminfo(&parsed).len(), 1);
    }

    #[test]
    fn meminfo_without_mem_available_marks_dram_computed_from_usage() {
        let meminfo = "\
MemTotal:       16777216 kB
MemFree:         4194304 kB
Buffers:         1048576 kB
Cached:          3145728 kB
";
        let parsed = parse_proc_meminfo(meminfo);
        assert!(!parsed.saw_mem_available);
        let pools = memory_pools_from_meminfo(&parsed);
        assert_eq!(pools.len(), 1);
        let dram = &pools[0];
        assert_eq!(
            dram.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(dram.measurement_source, "linux:proc_meminfo");
        assert_eq!(dram.reported_free_mb, None);
        assert_eq!(dram.available_mb, 8_192);
        assert!(dram.available_measured);
    }

    #[test]
    fn scans_drm_vram_fixture_and_synthesizes_gpu_pools() {
        let base = crate::test_support::unique_path("linux-drm-test");
        let card0_dev = base.join("card0").join("device");
        fs::create_dir_all(&card0_dev).expect("mkdir");
        // Connector entry should be ignored
        fs::create_dir_all(base.join("card0-DP-1")).expect("mkdir connector");

        // 16 GiB VRAM total, 14 GiB used (87.5% -> high pressure)
        fs::write(card0_dev.join("mem_info_vram_total"), "17179869184\n").expect("write");
        fs::write(card0_dev.join("mem_info_vram_used"), "15032385536\n").expect("write");
        // 16 GiB GTT total, 1 GiB used
        fs::write(card0_dev.join("mem_info_gtt_total"), "17179869184\n").expect("write");
        fs::write(card0_dev.join("mem_info_gtt_used"), "1073741824\n").expect("write");
        fs::write(card0_dev.join("vendor"), "0x1002\n").expect("write");
        fs::write(card0_dev.join("device"), "0x744c\n").expect("write");
        fs::write(card0_dev.join("product_name"), "AMD Radeon RX 7900 XTX\n").expect("write");

        let cards = scan_drm_vram_cards(&base);
        let _ = fs::remove_dir_all(&base);

        assert_eq!(cards.len(), 1);
        let pools = memory_pools_from_drm(&cards);
        assert_eq!(pools.len(), 2);

        let vram = &pools[0];
        assert_eq!(vram.id, "vram-gpu-0");
        assert_eq!(vram.medium, MemoryMedium::vram);
        assert_eq!(vram.adapter, "AMD Radeon RX 7900 XTX");
        assert_eq!(vram.total_mb, 16_384);
        assert_eq!(vram.used_mb, 14_336);
        assert_eq!(vram.available_mb, 2_048);
        assert_eq!(
            vram.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(vram.measurement_source, "linux:drm_sysfs");
        assert!(vram.available_measured);
        assert!((vram.usage_ratio - 0.875).abs() < 1e-6);
        assert_eq!(vram.pressure, PressureLevel::high);
        assert!(vram.dedicated);

        let gtt = &pools[1];
        assert_eq!(gtt.id, "shared-gpu-0");
        assert_eq!(gtt.medium, MemoryMedium::shared_gpu);
        assert_eq!(gtt.total_mb, 16_384);
        assert_eq!(gtt.used_mb, 1_024);
        assert_eq!(
            gtt.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(gtt.measurement_source, "linux:drm_sysfs");
        assert!(gtt.available_measured);
        assert!(!gtt.dedicated);
    }

    #[test]
    fn drm_missing_used_counters_yield_capacity_only_never_100_percent_free() {
        const MIB: u64 = 1024 * 1024;
        let cards = vec![DrmVramRaw {
            card_index: 0,
            adapter_name: "AMD Radeon Instinct".to_owned(),
            vram_total_bytes: Some(24_576 * MIB),
            vram_used_bytes: None,
            gtt_total_bytes: Some(16_384 * MIB),
            gtt_used_bytes: None,
        }];

        let pools = memory_pools_from_drm(&cards);
        assert_eq!(pools.len(), 2);

        let vram = &pools[0];
        assert_eq!(vram.id, "vram-gpu-0");
        assert_eq!(vram.total_mb, 24_576);
        assert_eq!(vram.used_mb, 0);
        assert_eq!(vram.available_mb, 0);
        assert!(!vram.available_measured);
        assert_eq!(vram.measurement_kind, MemoryMeasurementKind::capacity_only);
        assert_eq!(vram.measurement_source, "linux:drm_sysfs");
        assert_eq!(vram.reported_free_mb, None);
        assert_eq!(vram.usage_ratio, 0.0);
        assert_eq!(vram.pressure, PressureLevel::ok);

        let gtt = &pools[1];
        assert_eq!(gtt.id, "shared-gpu-0");
        assert_eq!(gtt.total_mb, 16_384);
        assert_eq!(gtt.used_mb, 0);
        assert_eq!(gtt.available_mb, 0);
        assert!(!gtt.available_measured);
        assert_eq!(gtt.measurement_kind, MemoryMeasurementKind::capacity_only);
        assert_eq!(gtt.measurement_source, "linux:drm_sysfs");
    }

    #[test]
    fn parses_nvidia_smi_csv_and_preserves_reported_free_and_driver_reservation() {
        let csv = "\
NVIDIA GeForce RTX 3050, 8192, 4325, 3569, 00000000:01:00.0
NVIDIA GeForce RTX 4090, 24576, 12000, 12576, 00000000:0A:00.0
NVIDIA RTX 4090 Reserved, 24564, 4000, 20000, 00000000:0B:00.0
";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 3);

        assert_eq!(gpus[0].index, 0);
        assert_eq!(gpus[0].name, "NVIDIA GeForce RTX 3050");
        assert_eq!(gpus[0].total_mb, 8_192);
        assert_eq!(gpus[0].used_mb, Some(4_325));
        assert_eq!(gpus[0].free_mb, Some(3_569));
        assert_eq!(gpus[0].pci_bus_id, "0000:01:00.0");

        assert_eq!(gpus[1].index, 1);
        assert_eq!(gpus[1].pci_bus_id, "0000:0a:00.0");

        let pools = memory_pools_from_nvidia(&gpus);
        assert_eq!(pools.len(), 3);

        let rtx3050 = &pools[0];
        assert_eq!(rtx3050.id, "vram-gpu-0");
        assert_eq!(rtx3050.medium, MemoryMedium::vram);
        assert_eq!(rtx3050.adapter, "NVIDIA GeForce RTX 3050");
        assert_eq!(rtx3050.total_mb, 8_192);
        assert_eq!(rtx3050.used_mb, 4_325);
        assert_eq!(rtx3050.available_mb, 3_569);
        assert_eq!(rtx3050.reported_free_mb, Some(3_569));
        assert_eq!(rtx3050.reserved_mb, Some(298));
        assert_eq!(rtx3050.measurement_kind, MemoryMeasurementKind::direct_free);
        assert_eq!(rtx3050.measurement_source, "linux:nvidia-smi");
        assert!(rtx3050.available_measured);
        assert!(rtx3050.dedicated);

        let rtx4090_clean = &pools[1];
        assert_eq!(rtx4090_clean.total_mb, 24_576);
        assert_eq!(rtx4090_clean.used_mb, 12_000);
        assert_eq!(rtx4090_clean.available_mb, 12_576);
        assert_eq!(rtx4090_clean.reported_free_mb, Some(12_576));
        assert_eq!(rtx4090_clean.reserved_mb, None);
        assert_eq!(
            rtx4090_clean.measurement_kind,
            MemoryMeasurementKind::direct_free
        );

        let rtx4090_reserved = &pools[2];
        assert_eq!(rtx4090_reserved.total_mb, 24_564);
        assert_eq!(rtx4090_reserved.used_mb, 4_000);
        assert_eq!(rtx4090_reserved.available_mb, 20_000);
        assert_eq!(rtx4090_reserved.reported_free_mb, Some(20_000));
        assert_eq!(rtx4090_reserved.reserved_mb, Some(564));
        assert_eq!(
            rtx4090_reserved.measurement_kind,
            MemoryMeasurementKind::direct_free
        );
        assert_eq!(rtx4090_reserved.measurement_source, "linux:nvidia-smi");
    }

    #[test]
    fn nvidia_missing_counters_distinguish_computed_direct_and_capacity_only() {
        let csv = "\
NVIDIA A100 Free Missing, 81920, 10240, [N/A], 00000000:01:00.0
NVIDIA A100 Used Missing, 81920, [N/A], 61440, 00000000:02:00.0
NVIDIA A100 Both Missing, 81920, [N/A], [N/A], 00000000:03:00.0
";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 3);
        assert_eq!(gpus[0].used_mb, Some(10_240));
        assert_eq!(gpus[0].free_mb, None);
        assert_eq!(gpus[1].used_mb, None);
        assert_eq!(gpus[1].free_mb, Some(61_440));
        assert_eq!(gpus[2].used_mb, None);
        assert_eq!(gpus[2].free_mb, None);

        let pools = memory_pools_from_nvidia(&gpus);
        assert_eq!(pools.len(), 3);

        // Free missing -> computed_from_usage
        let free_missing = &pools[0];
        assert_eq!(
            free_missing.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(free_missing.measurement_source, "linux:nvidia-smi");
        assert_eq!(free_missing.used_mb, 10_240);
        assert_eq!(free_missing.available_mb, 71_680);
        assert_eq!(free_missing.reported_free_mb, None);
        assert!(free_missing.available_measured);

        // Used missing -> direct_free
        let used_missing = &pools[1];
        assert_eq!(
            used_missing.measurement_kind,
            MemoryMeasurementKind::direct_free
        );
        assert_eq!(used_missing.used_mb, 20_480);
        assert_eq!(used_missing.available_mb, 61_440);
        assert_eq!(used_missing.reported_free_mb, Some(61_440));
        assert!(used_missing.available_measured);

        // Both missing -> capacity_only (NEVER 100% free!)
        let both_missing = &pools[2];
        assert_eq!(
            both_missing.measurement_kind,
            MemoryMeasurementKind::capacity_only
        );
        assert_eq!(both_missing.measurement_source, "linux:nvidia-smi");
        assert_eq!(both_missing.total_mb, 81_920);
        assert_eq!(both_missing.used_mb, 0);
        assert_eq!(both_missing.available_mb, 0);
        assert!(!both_missing.available_measured);
        assert_eq!(both_missing.reported_free_mb, None);
        assert_eq!(both_missing.usage_ratio, 0.0);
        assert_eq!(both_missing.pressure, PressureLevel::ok);
    }

    #[test]
    fn unbound_gpu_indices_do_not_alias_drm_cards() {
        let rows = parse_nvidia_rows(
            "N/A, Board, A, 8192, 0, 8192, 00000000:03:00.0\n100, Board B, 8192, 0, 8192, 00000000:04:00.0\n",
            true,
        );
        assert_eq!(rows[0].name, "Board, A");
        assert_eq!(rows[0].utilization, None);
        let drm = HashMap::from([
            ("0000:02:00.0".to_owned(), 0),
            ("0000:04:00.0".to_owned(), 1),
        ]);
        let indices = nvidia_indices(&rows, drm);
        assert_eq!(indices["0000:03:00.0"], 2);
        assert_eq!(indices["0000:04:00.0"], 1);
    }

    #[test]
    fn multi_gpu_host_emits_independent_per_device_pools_across_drm_and_nvidia() {
        const MIB: u64 = 1024 * 1024;
        // Card 2 is an AMD GPU with missing VRAM usage counter.
        let drm_cards = vec![DrmVramRaw {
            card_index: 2,
            adapter_name: "AMD Radeon RX 7800 XT".to_owned(),
            vram_total_bytes: Some(16_384 * MIB),
            vram_used_bytes: None,
            gtt_total_bytes: None,
            gtt_used_bytes: None,
        }];
        let drm_pools = memory_pools_from_drm(&drm_cards);
        let existing_vram_ids: HashSet<String> = drm_pools
            .iter()
            .filter(|p| p.medium == MemoryMedium::vram)
            .map(|p| p.id.clone())
            .collect();

        // Two NVIDIA GPUs mapped to card0 and card1.
        let nv_gpus = parse_nvidia_smi_csv(
            "\
NVIDIA GeForce RTX 4090, 24564, 4000, 20000, 00000000:01:00.0
NVIDIA GeForce RTX 4090, 24564, 18000, 6000, 00000000:02:00.0
",
        );
        let drm_card_by_pci = HashMap::from([
            ("0000:01:00.0".to_owned(), 0usize),
            ("0000:02:00.0".to_owned(), 1usize),
        ]);
        let mut all_pools = drm_pools;
        all_pools.extend(memory_pools_from_nvidia_with_context(
            &nv_gpus,
            &drm_card_by_pci,
            &existing_vram_ids,
        ));

        assert_eq!(all_pools.len(), 3);
        let gpu0 = all_pools.iter().find(|p| p.id == "vram-gpu-0").unwrap();
        let gpu1 = all_pools.iter().find(|p| p.id == "vram-gpu-1").unwrap();
        let gpu2 = all_pools.iter().find(|p| p.id == "vram-gpu-2").unwrap();

        assert_eq!(gpu0.available_mb, 20_000);
        assert_eq!(gpu0.reserved_mb, Some(564));
        assert_eq!(gpu0.measurement_kind, MemoryMeasurementKind::direct_free);
        assert!(gpu0.available_measured);

        assert_eq!(gpu1.available_mb, 6_000);
        assert_eq!(gpu1.reserved_mb, Some(564));
        assert_eq!(gpu1.measurement_kind, MemoryMeasurementKind::direct_free);
        assert!(gpu1.available_measured);

        assert_eq!(gpu2.adapter, "AMD Radeon RX 7800 XT");
        assert_eq!(gpu2.total_mb, 16_384);
        assert_eq!(gpu2.available_mb, 0);
        assert!(!gpu2.available_measured);
        assert_eq!(gpu2.measurement_kind, MemoryMeasurementKind::capacity_only);
    }

    #[test]
    fn gates_nvidia_smi_on_pci_vendor_10de() {
        let base = crate::test_support::unique_path("linux-nvidia-gate-test");

        // An Intel-only host must skip the NVIDIA probe.
        let intel_dev = base.join("bus/pci/devices/0000_00_02.0");
        fs::create_dir_all(&intel_dev).expect("mkdir");
        fs::write(intel_dev.join("vendor"), "0x8086\n").expect("write");
        assert!(!has_nvidia_pci_device(&base));

        // Add NVIDIA GPU (0x10de) -> true
        let nv_dev = base.join("bus/pci/devices/0000_01_00.0");
        fs::create_dir_all(&nv_dev).expect("mkdir");
        fs::write(nv_dev.join("vendor"), "0x10de\n").expect("write");
        assert!(has_nvidia_pci_device(&base));

        let _ = fs::remove_dir_all(&base);
    }
}
