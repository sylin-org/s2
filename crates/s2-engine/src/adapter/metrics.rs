use super::{HostFacts, S2Error, SystemAdapter};
use s2_spec::{MemoryMedium, MemoryPool, MetricSample, StorageVolume, round_ratio};

/// Acquire the same three sources on all native adapters. A failed source
/// cannot be represented by an empty series in the current response type.
pub fn standard_metrics(adapter: &dyn SystemAdapter) -> Result<Vec<MetricSample>, S2Error> {
    let facts = adapter.host_facts()?;
    let memory = adapter.memory_pools()?;
    let storage = adapter.storage_volumes()?;
    Ok(build_metrics(&facts, &memory, &storage))
}

/// Synthesizes normalized `0.0..=1.0` saturation samples across compute, memory, GPU, and storage.
fn build_metrics(
    facts: &HostFacts,
    memory: &[MemoryPool],
    storage: &[StorageVolume],
) -> Vec<MetricSample> {
    let mut samples = Vec::with_capacity(5);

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

    if let Some(dram) = memory
        .iter()
        .find(|m| m.medium == MemoryMedium::dram && m.total_mb > 0 && m.available_measured)
    {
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

    if let Some(commit) = memory
        .iter()
        .find(|m| m.medium == MemoryMedium::commit && m.total_mb > 0 && m.available_measured)
    {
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

    // A fixed diagnostic over all GPUs. Capacity-only sources invalidate the
    // whole ratio. Never combine a partial numerator with a full denominator.
    let vram = memory
        .iter()
        .filter(|p| p.medium == MemoryMedium::vram)
        .try_fold((0u64, 0u64, 0usize), |(used, total, count), p| {
            if !p.available_measured || p.total_mb == 0 {
                return None;
            }
            Some((
                used.checked_add(p.used_mb)?,
                total.checked_add(p.total_mb)?,
                count + 1,
            ))
        });
    if let Some((used, capacity, count)) = vram
        && capacity > 0
    {
        samples.push(MetricSample::new(
            "gpu.vram",
            "gpu",
            round_ratio(used, capacity),
            used as f64,
            capacity as f64,
            "MiB",
            format!("Aggregate dedicated VRAM across {count} measured pools"),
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
mod linux_tests {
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
        assert_eq!(metrics[4].unit, "MiB");
        let mut mixed = memory;
        let mut other = mixed[2].clone();
        other.id = "second".into();
        other.used_mb = 0;
        other.available_mb = other.total_mb;
        mixed.push(other);
        let rows = build_metrics(&facts, &mixed, &[]);
        let gpu = rows.iter().find(|r| r.id == "gpu.vram").unwrap();
        assert_eq!(gpu.utilization_ratio, 0.125);
        assert_eq!(gpu.capacity_value, 49152.0);
        mixed[3].available_measured = false;
        mixed[0].available_measured = false;
        assert!(
            build_metrics(&facts, &mixed, &[])
                .iter()
                .all(|r| r.id != "gpu.vram" && r.id != "memory.dram")
        );
        mixed[3].available_measured = true;
        mixed[3].total_mb = u64::MAX;
        assert!(
            build_metrics(&facts, &mixed, &[])
                .iter()
                .all(|r| r.id != "gpu.vram")
        );
    }
}
#[cfg(test)]
mod freebsd_tests {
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
