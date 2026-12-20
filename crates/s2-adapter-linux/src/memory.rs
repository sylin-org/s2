use crate::devices::pci_vendor_name;
use s2_engine::S2Error;
use s2_spec::{MemoryMedium, MemoryPool, RawMemoryPoolAtom};
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemInfoParsed {
    pub mem_total_kb: u64,
    pub mem_available_kb: u64,
    pub mem_free_kb: u64,
    pub buffers_kb: u64,
    pub cached_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
    pub committed_as_kb: Option<u64>,
    pub commit_limit_kb: Option<u64>,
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

/// Parses `/proc/meminfo` into structured KiB counters.
pub fn parse_proc_meminfo(content: &str) -> MemInfoParsed {
    let mut parsed = MemInfoParsed::default();
    let mut saw_mem_available = false;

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
                saw_mem_available = true;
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

    if !saw_mem_available {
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
        pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "dram-system".to_owned(),
            name: "System Physical DRAM".to_owned(),
            medium: MemoryMedium::dram,
            adapter: "system".to_owned(),
            total_mb,
            used_mb,
            available_mb,
        }));
    }

    match (parsed.commit_limit_kb, parsed.committed_as_kb) {
        (Some(limit_kb), Some(committed_kb)) if limit_kb > 0 => {
            let total_mb = limit_kb / 1024;
            let used_mb = committed_kb / 1024;
            let available_mb = total_mb.saturating_sub(used_mb);
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "commit-system".to_owned(),
                name: "Kernel Virtual Memory Commit".to_owned(),
                medium: MemoryMedium::commit,
                adapter: "system".to_owned(),
                total_mb,
                used_mb,
                available_mb,
            }));
        }
        _ if parsed.swap_total_kb > 0 => {
            let total_kb = parsed.mem_total_kb.saturating_add(parsed.swap_total_kb);
            let avail_kb = parsed
                .mem_available_kb
                .saturating_add(parsed.swap_free_kb)
                .min(total_kb);
            let total_mb = total_kb / 1024;
            let available_mb = avail_kb / 1024;
            let used_mb = total_mb.saturating_sub(available_mb);
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "commit-system".to_owned(),
                name: "System Commit (DRAM + Swap)".to_owned(),
                medium: MemoryMedium::commit,
                adapter: "system".to_owned(),
                total_mb,
                used_mb,
                available_mb,
            }));
        }
        _ => {}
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
            let used_mb = card.vram_used_bytes.unwrap_or(0) / MIB;
            let available_mb = total_mb.saturating_sub(used_mb);
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: format!("vram-gpu-{}", card.card_index),
                name: format!("{} Dedicated VRAM", card.adapter_name),
                medium: MemoryMedium::vram,
                adapter: card.adapter_name.clone(),
                total_mb,
                used_mb,
                available_mb,
            }));
        }

        if let Some(total_bytes) = card.gtt_total_bytes.filter(|&b| b > 0) {
            let total_mb = total_bytes / MIB;
            let used_mb = card.gtt_used_bytes.unwrap_or(0) / MIB;
            let available_mb = total_mb.saturating_sub(used_mb);
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: format!("shared-gpu-{}", card.card_index),
                name: format!("{} Shared GTT Aperture", card.adapter_name),
                medium: MemoryMedium::shared_gpu,
                adapter: card.adapter_name.clone(),
                total_mb,
                used_mb,
                available_mb,
            }));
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
        let vram_used_bytes = read_u64_file(&dev_dir.join("mem_info_vram_used")).or_else(|| {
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

/// Reads all Linux memory pools (`/proc/meminfo` + `/sys/class/drm`).
pub fn read_memory_pools() -> Result<Vec<MemoryPool>, S2Error> {
    let meminfo_raw = fs::read_to_string("/proc/meminfo")
        .map_err(|e| S2Error::Adapter(format!("failed to read /proc/meminfo: {e}")))?;
    let parsed = parse_proc_meminfo(&meminfo_raw);
    let mut pools = memory_pools_from_meminfo(&parsed);

    let drm_cards = scan_drm_vram_cards(Path::new("/sys/class/drm"));
    pools.extend(memory_pools_from_drm(&drm_cards));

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
        let parsed = parse_proc_meminfo(meminfo);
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
        assert!((dram.usage_ratio - 0.375).abs() < 1e-6);
        assert_eq!(dram.pressure, PressureLevel::ok);
        assert!(dram.dedicated);

        let commit = &pools[1];
        assert_eq!(commit.id, "commit-system");
        assert_eq!(commit.medium, MemoryMedium::commit);
        assert_eq!(commit.total_mb, 24_576);
        assert_eq!(commit.used_mb, 12_288);
        assert!((commit.usage_ratio - 0.5).abs() < 1e-6);
        assert!(!commit.dedicated);
    }

    #[test]
    fn scans_drm_vram_fixture_and_synthesizes_gpu_pools() {
        let base = std::env::temp_dir().join(format!(
            "s2-linux-drm-test-{}",
            std::process::id()
        ));
        let card0_dev = base.join("card0").join("device");
        let _ = fs::remove_dir_all(&base);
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
        fs::write(
            card0_dev.join("product_name"),
            "AMD Radeon RX 7900 XTX\n",
        )
        .expect("write");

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
        assert!((vram.usage_ratio - 0.875).abs() < 1e-6);
        assert_eq!(vram.pressure, PressureLevel::high);
        assert!(vram.dedicated);

        let gtt = &pools[1];
        assert_eq!(gtt.id, "shared-gpu-0");
        assert_eq!(gtt.medium, MemoryMedium::shared_gpu);
        assert_eq!(gtt.total_mb, 16_384);
        assert_eq!(gtt.used_mb, 1_024);
        assert!(!gtt.dedicated);
    }
}
