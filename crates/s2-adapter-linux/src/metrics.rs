use s2_engine::HostFacts;
use s2_spec::{MemoryMedium, MemoryPool, MetricSample, StorageVolume, round_ratio};

/// Synthesizes normalized `0.0..=1.0` saturation samples across compute, memory, GPU, and storage.
pub fn build_metrics(
    facts: &HostFacts,
    memory: &[MemoryPool],
    storage: &[StorageVolume],
) -> Vec<MetricSample> {
    let mut samples = Vec::new();

    samples.push(MetricSample::new(
        "cpu.total",
        "compute",
        facts.cpu_usage_ratio,
        (facts.cpu_usage_ratio * 1000.0).round() / 10.0,
        100.0,
        "%",
        format!(
            "{}C/{}T active compute load ({})",
            facts.physical_cores, facts.logical_cpus, facts.cpu_brand
        ),
    ));

    if let Some(dram) = memory.iter().find(|m| m.medium == MemoryMedium::dram) {
        samples.push(MetricSample::new(
            "memory.dram",
            "memory",
            dram.usage_ratio,
            dram.used_mb as f64,
            dram.total_mb as f64,
            "MiB",
            "Physical DRAM utilization",
        ));
    }

    if let Some(commit) = memory.iter().find(|m| m.medium == MemoryMedium::commit) {
        samples.push(MetricSample::new(
            "memory.commit",
            "memory",
            commit.usage_ratio,
            commit.used_mb as f64,
            commit.total_mb as f64,
            "MiB",
            "Kernel virtual memory commit saturation",
        ));
    }

    let vram_pools: Vec<&MemoryPool> = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram && m.total_mb > 0)
        .collect();
    if !vram_pools.is_empty() {
        let used_total: u64 = vram_pools.iter().map(|m| m.used_mb).sum();
        let cap_total: u64 = vram_pools.iter().map(|m| m.total_mb).sum();
        let label = if vram_pools.len() == 1 {
            format!("{} dedicated VRAM utilization", vram_pools[0].adapter)
        } else {
            format!(
                "Aggregate dedicated VRAM across {} GPUs",
                vram_pools.len()
            )
        };
        samples.push(MetricSample::new(
            "gpu.vram",
            "gpu",
            round_ratio(used_total, cap_total),
            used_total as f64,
            cap_total as f64,
            "MiB",
            label,
        ));
    }

    let peak_vol = storage
        .iter()
        .filter(|v| !v.readonly && v.total_mb > 0)
        .max_by(|a, b| a.usage_ratio.total_cmp(&b.usage_ratio));
    if let Some(vol) = peak_vol {
        samples.push(MetricSample::new(
            "storage.peak",
            "storage",
            vol.usage_ratio,
            vol.used_mb as f64,
            vol.total_mb as f64,
            "MiB",
            format!("Peak writable volume `{}` ({})", vol.mount, vol.filesystem),
        ));
    }

    samples
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::{BusFamily, RawMemoryPoolAtom, RawStorageVolumeAtom};

    #[test]
    fn builds_normalized_saturation_metrics() {
        let facts = HostFacts {
            hostname: "cachy-box".into(),
            os_family: "linux".into(),
            os_version: "CachyOS".into(),
            kernel_build: "6.14.2-cachyos".into(),
            arch: "x86_64".into(),
            cpu_brand: "AMD Ryzen 9 7950X".into(),
            physical_cores: 16,
            logical_cpus: 32,
            cpu_usage_ratio: 0.25,
            uptime_secs: 3600,
        };
        let memory = vec![
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "dram-system".into(),
                name: "System Physical DRAM".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: 32_768,
                used_mb: 16_384,
                available_mb: 16_384,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "commit-system".into(),
                name: "Kernel Virtual Memory Commit".into(),
                medium: MemoryMedium::commit,
                adapter: "system".into(),
                total_mb: 40_960,
                used_mb: 20_480,
                available_mb: 20_480,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "vram-gpu-0".into(),
                name: "AMD Radeon RX 7900 XTX Dedicated VRAM".into(),
                medium: MemoryMedium::vram,
                adapter: "AMD Radeon RX 7900 XTX".into(),
                total_mb: 24_576,
                used_mb: 6_144,
                available_mb: 18_432,
            }),
        ];
        let storage = vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "root".into(),
            mount: "/".into(),
            label: "nvme0n1".into(),
            filesystem: "btrfs".into(),
            bus: BusFamily::nvme,
            removable: false,
            readonly: false,
            total_mb: 1_000_000,
            available_mb: 200_000,
        })];

        let metrics = build_metrics(&facts, &memory, &storage);
        let ids: Vec<&str> = metrics.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "cpu.total",
                "memory.dram",
                "memory.commit",
                "gpu.vram",
                "storage.peak"
            ]
        );
        assert!((metrics[0].utilization_ratio - 0.25).abs() < 1e-6);
        assert!((metrics[1].utilization_ratio - 0.5).abs() < 1e-6);
        assert!((metrics[3].utilization_ratio - 0.25).abs() < 1e-6);
        assert!((metrics[4].utilization_ratio - 0.8).abs() < 1e-6);
    }
}
