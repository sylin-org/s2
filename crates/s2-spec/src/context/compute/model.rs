use linqr::prelude::*;
use serde::{Deserialize, Serialize};

/// Resource pressure bands synthesized consistently across memory and storage pools.
#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PressureLevel {
    ok,
    elevated,
    high,
    critical,
}

impl PressureLevel {
    pub fn from_ratio(ratio: f64) -> Self {
        if ratio >= 0.94 {
            Self::critical
        } else if ratio >= 0.85 {
            Self::high
        } else if ratio >= 0.72 {
            Self::elevated
        } else {
            Self::ok
        }
    }
}

pub fn round_ratio(used: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        let raw = (used as f64) / (total as f64);
        (raw * 10_000.0).round() / 10_000.0
    }
}

// ============================================================================
// 1. MEMORY POOLS (Archetype: Pool & Claims — DRAM + Commit + DXGI GPU VRAM)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryMedium {
    dram,
    vram,
    shared_gpu,
    commit,
}

/// Provenance and measurement scope of a [`MemoryPool`]'s `available_mb` / `used_mb` readings.
///
/// Preserves reported free memory, driver reservations, OS budgets, computed estimates, and
/// capacity-only pools as distinct evidence so downstream queries and workload planners never
/// conflate an OS budget or missing counter with guaranteed free dedicated memory.
#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum MemoryMeasurementKind {
    /// Directly reported free/available headroom (e.g., `/proc/meminfo` `MemAvailable`,
    /// Win32 `GlobalMemoryStatusEx`, `nvidia-smi` `memory.free` preserving driver reservations).
    #[default]
    direct_free,
    /// Computed as `total_mb - measured_used_mb` from system-wide usage counters
    /// (e.g., Linux DRM `mem_info_vram_used`, Win32 PDH `\GPU Adapter Memory(*)\Dedicated Usage`).
    computed_from_usage,
    /// OS per-process/policy allocation budget (`DXGI_QUERY_VIDEO_MEMORY_INFO` `Budget - CurrentUsage`).
    /// Distinct from cross-process free physical VRAM.
    os_budget,
    /// Total capacity is known, but live usage/free counters are absent or unreadable.
    /// `available_mb` is `0` and `available_measured` is `false` — missing usage NEVER implies 100% free.
    capacity_only,
    /// An observed reservation counter and a reference limit that is not enforced.
    /// Usage can exceed that reference. No allocatable headroom can be derived.
    accounting_only,
}

impl MemoryMeasurementKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::direct_free => "direct_free",
            Self::computed_from_usage => "computed_from_usage",
            Self::os_budget => "os_budget",
            Self::capacity_only => "capacity_only",
            Self::accounting_only => "accounting_only",
        }
    }
}

/// Optional measurement provenance supplied by OS adapters alongside [`RawMemoryPoolAtom`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEvidence {
    pub measurement_kind: MemoryMeasurementKind,
    pub measurement_source: String,
    pub reported_free_mb: Option<u64>,
    pub reserved_mb: Option<u64>,
    pub os_budget_mb: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct RawMemoryPoolAtom {
    pub id: String,
    pub name: String,
    pub medium: MemoryMedium,
    pub adapter: String,
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryPool {
    pub id: String,
    pub name: String,
    pub medium: MemoryMedium,
    pub adapter: String,
    pub total_mb: u64,
    pub used_mb: u64,
    pub available_mb: u64,
    /// Directly reported free memory in MiB when the backend exposes a native free counter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_free_mb: Option<u64>,
    /// Driver/firmware reserved memory in MiB when distinguishable (e.g. `nvidia-smi` `total - used - free`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_mb: Option<u64>,
    /// OS allocation budget in MiB when reported (e.g. DXGI `Budget`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_budget_mb: Option<u64>,
    /// Measurement scope classifying how `available_mb` / `used_mb` were obtained.
    #[serde(default)]
    pub measurement_kind: MemoryMeasurementKind,
    /// Native source identifier (e.g. `linux:nvidia-smi`, `linux:drm_sysfs`, `win32:pdh_gpu_adapter_memory`).
    #[serde(default)]
    pub measurement_source: String,
    /// True when the source supports an allocatable headroom estimate.
    #[serde(default = "default_true")]
    pub available_measured: bool,
    /// Synthetic Stage-2 utilization ratio (`0.0..=1.0`, `0.0` when `!available_measured`).
    pub usage_ratio: f64,
    /// Synthetic Stage-2 pressure classification.
    pub pressure: PressureLevel,
    /// Synthetic Stage-2 true when backed by dedicated physical chips (DRAM or discrete VRAM).
    pub dedicated: bool,
}

fn default_true() -> bool {
    true
}

impl MemoryPool {
    pub fn from_atom(atom: RawMemoryPoolAtom) -> Self {
        let reported_free_mb = Some(atom.available_mb);
        Self::from_measured(
            atom,
            MemoryEvidence {
                measurement_kind: MemoryMeasurementKind::direct_free,
                measurement_source: "native".to_owned(),
                reported_free_mb,
                reserved_mb: None,
                os_budget_mb: None,
            },
        )
    }

    /// Constructs a [`MemoryPool`] with explicit measurement provenance.
    ///
    /// Enforces the invariant that [`MemoryMeasurementKind::capacity_only`] ALWAYS sets
    /// `used_mb = 0`, `available_mb = 0`, `available_measured = false`, `usage_ratio = 0.0`,
    /// and `pressure = PressureLevel::ok` so missing usage counters can NEVER masquerade as
    /// 100% free memory.
    pub fn from_measured(atom: RawMemoryPoolAtom, evidence: MemoryEvidence) -> Self {
        let dedicated = matches!(atom.medium, MemoryMedium::dram | MemoryMedium::vram);
        let accounting = evidence.measurement_kind == MemoryMeasurementKind::accounting_only;
        let available_measured =
            !accounting && evidence.measurement_kind != MemoryMeasurementKind::capacity_only;
        let (used_mb, available_mb, usage_ratio, pressure) = if accounting {
            (atom.used_mb, 0, 0.0, PressureLevel::ok)
        } else if available_measured {
            let used = atom.used_mb.min(atom.total_mb);
            let avail = atom.available_mb.min(atom.total_mb);
            let ratio = round_ratio(used, atom.total_mb);
            let press = PressureLevel::from_ratio(ratio);
            (used, avail, ratio, press)
        } else {
            (0, 0, 0.0, PressureLevel::ok)
        };
        Self {
            id: atom.id,
            name: atom.name,
            medium: atom.medium,
            adapter: atom.adapter,
            total_mb: atom.total_mb,
            used_mb,
            available_mb,
            reported_free_mb: if available_measured {
                evidence.reported_free_mb
            } else {
                None
            },
            reserved_mb: evidence.reserved_mb,
            os_budget_mb: evidence.os_budget_mb,
            measurement_kind: evidence.measurement_kind,
            measurement_source: evidence.measurement_source,
            available_measured,
            usage_ratio,
            pressure,
            dedicated,
        }
    }
}

#[rules]
impl MemoryPool {
    /// Memory and VRAM pools should keep at least 10% headroom to avoid paging or PCIe thrash.
    #[should("MEM_POOL_HEADROOM")]
    pub fn healthy_headroom(&self) -> bool {
        !self.available_measured || self.total_mb == 0 || self.usage_ratio < 0.90
    }
}
