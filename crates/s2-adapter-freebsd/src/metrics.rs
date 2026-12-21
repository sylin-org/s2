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
    fn builds_freebsd_saturation_metrics() {
        let facts = HostFacts {
            hostname: "bsd-node-01".into(),
            os_family: "freebsd".into(),
            os_version: "FreeBSD 15.2-RELEASE".into(),
            kernel_build: "15.2-RELEASE".into(),
            arch: "x86_64".into(),
            cpu_brand: "Intel(R) Pentium(R) Silver J5005 CPU @ 1.50GHz".into(),
            physical_cores: 4,
            logical_cpus: 4,
            cpu_usage_ratio: 0.15,
            uptime_secs: 3600,
        };
        let memory = vec![
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "dram-system".into(),
                name: "System Physical DRAM".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: 7_792,
                used_mb: 1_948,
                available_mb: 5_844,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "commit-system".into(),
                name: "Kernel Virtual Memory Commit".into(),
                medium: MemoryMedium::commit,
                adapter: "system".into(),
                total_mb: 9_840,
                used_mb: 1_948,
                available_mb: 7_892,
            }),
        ];
        let storage = vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "root".into(),
            mount: "/".into(),
            label: "64GB SATA Flash Drive (zfs: 12 datasets)".into(),
            filesystem: "zfs".into(),
            bus: BusFamily::sata,
            removable: false,
            readonly: false,
            total_mb: 53_248,
            available_mb: 48_648,
        })];

        let metrics = build_metrics(&facts, &memory, &storage);
        let ids: Vec<&str> = metrics.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["cpu.total", "memory.dram", "memory.commit", "storage.peak"]
        );
        assert!((metrics[0].utilization_ratio - 0.15).abs() < 1e-6);
        assert!((metrics[1].utilization_ratio - 0.25).abs() < 1e-6);
        assert!((metrics[3].utilization_ratio - 0.0864).abs() < 1e-4);
    }
}
