use crate::host::{CpuSampler, collect_host_facts};
use crate::memory::collect_memory_pools;
use crate::storage::collect_storage_volumes;
use s2_engine::S2Error;
use s2_spec::{MemoryMedium, MetricSample};

pub fn collect_metrics(cpu_sampler: &CpuSampler) -> Result<Vec<MetricSample>, S2Error> {
    let mut samples = Vec::with_capacity(5);

    // 1. CPU utilization
    if let Ok(facts) = collect_host_facts(cpu_sampler) {
        let pct = (facts.cpu_usage_ratio * 100.0 * 10.0).round() / 10.0;
        samples.push(MetricSample::new(
            "cpu.total",
            "compute",
            facts.cpu_usage_ratio,
            pct,
            100.0,
            "%",
            format!(
                "{}C/{}T active compute load ({})",
                facts.physical_cores, facts.logical_cpus, facts.cpu_brand
            ),
        ));
    }

    // 2. DRAM, Commit, and GPU VRAM utilization
    if let Ok(pools) = collect_memory_pools() {
        if let Some(dram) = pools.iter().find(|p| p.medium == MemoryMedium::dram) {
            samples.push(MetricSample::new(
                "memory.dram",
                "memory",
                dram.usage_ratio,
                dram.used_mb as f64,
                dram.total_mb as f64,
                "MiB",
                format!(
                    "Physical DRAM utilization ({} MiB free)",
                    dram.available_mb
                ),
            ));
        }

        if let Some(commit) = pools.iter().find(|p| p.medium == MemoryMedium::commit) {
            samples.push(MetricSample::new(
                "memory.commit",
                "memory",
                commit.usage_ratio,
                commit.used_mb as f64,
                commit.total_mb as f64,
                "MiB",
                format!(
                    "OS virtual commit utilization ({} MiB headroom)",
                    commit.available_mb
                ),
            ));
        }

        if let Some(vram) = pools
            .iter()
            .filter(|p| p.medium == MemoryMedium::vram && p.total_mb > 0)
            .max_by(|a, b| a.total_mb.cmp(&b.total_mb))
        {
            samples.push(MetricSample::new(
                "gpu.vram",
                "gpu",
                vram.usage_ratio,
                vram.used_mb as f64,
                vram.total_mb as f64,
                "MiB",
                format!(
                    "{} dedicated VRAM ({} MiB available)",
                    vram.adapter, vram.available_mb
                ),
            ));
        }
    }

    // 3. Peak writable storage volume utilization
    if let Ok(vols) = collect_storage_volumes()
        && let Some(peak) = vols
            .iter()
            .filter(|v| !v.readonly && v.total_mb > 0)
            .max_by(|a, b| {
                a.usage_ratio
                    .partial_cmp(&b.usage_ratio)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    {
        let used_gb = ((peak.used_mb as f64) / 1024.0 * 10.0).round() / 10.0;
        let total_gb = ((peak.total_mb as f64) / 1024.0 * 10.0).round() / 10.0;
        samples.push(MetricSample::new(
            "storage.peak",
            "storage",
            peak.usage_ratio,
            used_gb,
            total_gb,
            "GiB",
            format!(
                "Peak writable volume {} ({}, {:?})",
                peak.mount, peak.filesystem, peak.bus
            ),
        ));
    }

    Ok(samples)
}
