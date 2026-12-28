use crate::cmd::{CMD_TIMEOUT, run_cmd_capture};
use crate::host::parse_sysctl_kv;
use s2_engine::S2Error;
use s2_spec::{MemoryEvidence, MemoryMeasurementKind, MemoryMedium, MemoryPool, RawMemoryPoolAtom};

const MEMORY_SYSCTL_ARGS: &[&str] = &[
    "-i",
    "hw.physmem",
    "vm.stats.vm.v_page_size",
    "vm.stats.vm.v_page_count",
    "vm.stats.vm.v_free_count",
    "vm.stats.vm.v_inactive_count",
    "vm.stats.vm.v_active_count",
    "vm.stats.vm.v_wire_count",
    "vm.stats.vm.v_laundry_count",
    "vm.swap_total",
    "vm.swap_reserved",
    "kstat.zfs.misc.arcstats.size",
    "kstat.zfs.misc.arcstats.c_min",
    "kstat.zfs.misc.arcstats.c_max",
];

const MIB: u64 = 1024 * 1024;

/// Structured raw counters from FreeBSD VM and optional ZFS ARC `sysctl` OIDs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FreeBsdMemorySysctl {
    pub physmem: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub free_count: u64,
    pub inactive_count: u64,
    pub active_count: u64,
    pub wire_count: u64,
    pub laundry_count: u64,
    pub swap_total: u64,
    pub swap_reserved: u64,
    pub arc_size: Option<u64>,
    pub arc_c_min: Option<u64>,
    pub arc_c_max: Option<u64>,
}

/// Parses batched `sysctl -i ...` memory and ZFS ARC output.
pub fn parse_memory_sysctl(output: &str) -> FreeBsdMemorySysctl {
    let kv = parse_sysctl_kv(output);
    let get_u64 = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok());

    FreeBsdMemorySysctl {
        physmem: get_u64("hw.physmem").unwrap_or(0),
        page_size: get_u64("vm.stats.vm.v_page_size").unwrap_or(4096),
        page_count: get_u64("vm.stats.vm.v_page_count").unwrap_or(0),
        free_count: get_u64("vm.stats.vm.v_free_count").unwrap_or(0),
        inactive_count: get_u64("vm.stats.vm.v_inactive_count").unwrap_or(0),
        active_count: get_u64("vm.stats.vm.v_active_count").unwrap_or(0),
        wire_count: get_u64("vm.stats.vm.v_wire_count").unwrap_or(0),
        laundry_count: get_u64("vm.stats.vm.v_laundry_count").unwrap_or(0),
        swap_total: get_u64("vm.swap_total").unwrap_or(0),
        swap_reserved: get_u64("vm.swap_reserved").unwrap_or(0),
        arc_size: get_u64("kstat.zfs.misc.arcstats.size"),
        arc_c_min: get_u64("kstat.zfs.misc.arcstats.c_min"),
        arc_c_max: get_u64("kstat.zfs.misc.arcstats.c_max"),
    }
}

/// Synthesizes S² `dram-system` and `commit-system` `MemoryPool` records from FreeBSD VM counters,
/// accounting for reclaimable ZFS ARC (`arc_size - arc_c_min`) inside `v_wire_count`.
pub fn memory_pools_from_sysctl(raw: &FreeBsdMemorySysctl) -> Vec<MemoryPool> {
    let page_size = if raw.page_size > 0 {
        raw.page_size
    } else {
        4096
    };
    let total_bytes = if raw.page_count > 0 {
        raw.page_count.saturating_mul(page_size)
    } else {
        raw.physmem
    };

    if total_bytes == 0 {
        return Vec::new();
    }

    let arc_reclaimable = match (raw.arc_size, raw.arc_c_min) {
        (Some(size), Some(c_min)) => size.saturating_sub(c_min),
        (Some(size), None) => size,
        _ => 0,
    };

    let reclaimable_pages = raw
        .free_count
        .saturating_add(raw.inactive_count)
        .saturating_add(raw.laundry_count);
    let available_bytes = reclaimable_pages
        .saturating_mul(page_size)
        .saturating_add(arc_reclaimable)
        .min(total_bytes);

    let total_mb = total_bytes / MIB;
    let available_mb = (available_bytes / MIB).min(total_mb);
    let used_mb = total_mb.saturating_sub(available_mb);

    let dram_source = if raw.arc_size.is_some() {
        "freebsd:sysctl_vm_zfs_arc"
    } else {
        "freebsd:sysctl_vm"
    };
    let dram_pool = MemoryPool::from_measured(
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
            measurement_kind: MemoryMeasurementKind::direct_free,
            measurement_source: dram_source.to_owned(),
            reported_free_mb: Some(available_mb),
            reserved_mb: None,
            os_budget_mb: None,
        },
    );

    let swap_total_mb = raw.swap_total / MIB;
    let swap_reserved_mb = raw.swap_reserved / MIB;
    let commit_total_mb = total_mb.saturating_add(swap_total_mb);
    let commit_used_mb = used_mb
        .saturating_add(swap_reserved_mb)
        .min(commit_total_mb);
    let commit_available_mb = commit_total_mb.saturating_sub(commit_used_mb);

    let commit_pool = MemoryPool::from_measured(
        RawMemoryPoolAtom {
            id: "commit-system".to_owned(),
            name: "Kernel Virtual Memory Commit".to_owned(),
            medium: MemoryMedium::commit,
            adapter: "system".to_owned(),
            total_mb: commit_total_mb,
            used_mb: commit_used_mb,
            available_mb: commit_available_mb,
        },
        MemoryEvidence {
            measurement_kind: MemoryMeasurementKind::computed_from_usage,
            measurement_source: "freebsd:sysctl_vm_swap".to_owned(),
            reported_free_mb: None,
            reserved_mb: None,
            os_budget_mb: None,
        },
    );

    vec![dram_pool, commit_pool]
}

/// Reads live FreeBSD memory pools via a single batched `sysctl -i` call.
pub fn read_memory_pools() -> Result<Vec<MemoryPool>, S2Error> {
    let out = run_cmd_capture("sysctl", MEMORY_SYSCTL_ARGS, CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute memory sysctl: {e}")))?;
    if !out.success && out.stdout.is_empty() {
        return Err(S2Error::Adapter(format!(
            "`sysctl -i` memory query failed: {}",
            out.stderr_string().trim()
        )));
    }
    let parsed = parse_memory_sysctl(&out.stdout_string());
    let pools = memory_pools_from_sysctl(&parsed);
    if pools.is_empty() {
        return Err(S2Error::Adapter(
            "FreeBSD memory sysctl returned zero total physical memory".to_owned(),
        ));
    }
    Ok(pools)
}

/// Convenience helper returning host physical DRAM in MiB for process `memory_share` calculation.
pub fn read_total_dram_mb() -> u64 {
    read_memory_pools()
        .ok()
        .and_then(|pools| {
            pools
                .into_iter()
                .find(|p| p.medium == MemoryMedium::dram)
                .map(|p| p.total_mb)
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::PressureLevel;

    const FREEBSD_ZFS_MEMORY_FIXTURE: &str = "\
hw.physmem: 8355758080
vm.stats.vm.v_page_size: 4096
vm.stats.vm.v_page_count: 1995000
vm.stats.vm.v_free_count: 950000
vm.stats.vm.v_inactive_count: 120000
vm.stats.vm.v_active_count: 180000
vm.stats.vm.v_wire_count: 720000
vm.stats.vm.v_laundry_count: 25000
vm.swap_total: 2147483648
vm.swap_reserved: 268435456
kstat.zfs.misc.arcstats.size: 2201170739
kstat.zfs.misc.arcstats.c_min: 268435456
kstat.zfs.misc.arcstats.c_max: 7280000000
";

    const FREEBSD_UFS_ONLY_MEMORY_FIXTURE: &str = "\
hw.physmem: 4294967296
vm.stats.vm.v_page_size: 4096
vm.stats.vm.v_page_count: 1048576
vm.stats.vm.v_free_count: 524288
vm.stats.vm.v_inactive_count: 131072
vm.stats.vm.v_active_count: 262144
vm.stats.vm.v_wire_count: 131072
vm.stats.vm.v_laundry_count: 0
vm.swap_total: 1073741824
vm.swap_reserved: 0
";

    #[test]
    fn zfs_arc_reclaimable_accounting_prevents_false_memory_pressure() {
        let parsed = parse_memory_sysctl(FREEBSD_ZFS_MEMORY_FIXTURE);
        assert_eq!(parsed.arc_size, Some(2_201_170_739));
        assert_eq!(parsed.arc_c_min, Some(268_435_456));

        let pools = memory_pools_from_sysctl(&parsed);
        assert_eq!(pools.len(), 2);

        let dram = &pools[0];
        assert_eq!(dram.id, "dram-system");
        assert_eq!(dram.medium, MemoryMedium::dram);
        assert_eq!(dram.used_mb + dram.available_mb, dram.total_mb);
        // Reclaimable pages = (950_000 + 120_000 + 25_000) * 4096 = 4_485_120_000 (~4277 MiB)
        // Reclaimable ARC = 2_201_170_739 - 268_435_456 = 1_932_735_283 (~1843 MiB)
        // Total available ~6120 MiB out of ~7792 MiB => usage ~21.5% (PressureLevel::ok)
        assert_eq!(dram.total_mb, 7_792);
        assert_eq!(dram.available_mb, 6_120);
        assert_eq!(dram.used_mb, 1_672);
        assert_eq!(dram.pressure, PressureLevel::ok);
        assert_eq!(dram.measurement_kind, MemoryMeasurementKind::direct_free);
        assert_eq!(dram.measurement_source, "freebsd:sysctl_vm_zfs_arc");
        assert_eq!(dram.reported_free_mb, Some(6_120));
        assert!(dram.available_measured);

        let commit = &pools[1];
        assert_eq!(commit.id, "commit-system");
        assert_eq!(commit.medium, MemoryMedium::commit);
        assert_eq!(commit.total_mb, 7_792 + 2_048);
        assert_eq!(commit.used_mb, 1_672 + 256);
        assert_eq!(commit.used_mb + commit.available_mb, commit.total_mb);
        assert_eq!(
            commit.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(commit.measurement_source, "freebsd:sysctl_vm_swap");
        assert_eq!(commit.reported_free_mb, None);
        assert!(commit.available_measured);
    }

    #[test]
    fn ufs_only_host_without_zfs_arc_oids_computes_cleanly() {
        let parsed = parse_memory_sysctl(FREEBSD_UFS_ONLY_MEMORY_FIXTURE);
        assert_eq!(parsed.arc_size, None);
        assert_eq!(parsed.arc_c_min, None);

        let pools = memory_pools_from_sysctl(&parsed);
        assert_eq!(pools.len(), 2);

        let dram = &pools[0];
        assert_eq!(dram.total_mb, 4_096);
        assert_eq!(dram.available_mb, 2_560); // (524288 + 131072) * 4096 / MiB
        assert_eq!(dram.used_mb, 1_536);
        assert_eq!(dram.used_mb + dram.available_mb, dram.total_mb);
        assert_eq!(dram.measurement_kind, MemoryMeasurementKind::direct_free);
        assert_eq!(dram.measurement_source, "freebsd:sysctl_vm");
        assert_eq!(dram.reported_free_mb, Some(2_560));
        assert!(dram.available_measured);

        let commit = &pools[1];
        assert_eq!(commit.total_mb, 5_120);
        assert_eq!(commit.used_mb, 1_536);
        assert_eq!(commit.available_mb, 3_584);
        assert_eq!(
            commit.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(commit.measurement_source, "freebsd:sysctl_vm_swap");
        assert_eq!(commit.reported_free_mb, None);
        assert!(commit.available_measured);
    }
}
