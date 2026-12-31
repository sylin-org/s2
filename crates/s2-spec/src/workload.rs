use crate::fleet_query::{FleetFailureKind, can_conclusively_prune_peer_for_vram};
use crate::observation::{CoverageState, ObservationCoverage, SourceObservation};
use crate::{
    AnomalyFinding, CardHealth, CardTrust, MachineCard, MemoryMeasurementKind, MemoryMedium,
    MemoryPool, StorageVolume,
};
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// Default maximum acceptable evidence age (in seconds) before a measurement is considered stale.
pub const DEFAULT_WORKLOAD_MAX_EVIDENCE_AGE_SECS: u64 = 60;

/// Built-in read-only workload suitability profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadProfile {
    Inference,
    Encoding,
    Build,
}

impl WorkloadProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inference => "inference",
            Self::Encoding => "encoding",
            Self::Build => "build",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "inference" | "llm" | "ml" | "ai" => Some(Self::Inference),
            "encoding" | "encode" | "transcode" | "video" => Some(Self::Encoding),
            "build" | "compile" | "ci" => Some(Self::Build),
            _ => None,
        }
    }

    /// True when this profile requires a hardware GPU accelerator.
    pub fn requires_gpu(self) -> bool {
        matches!(self, Self::Inference | Self::Encoding)
    }

    /// Default permissible GPU memory measurement scopes for this profile.
    pub fn default_permissible_gpu_scopes(self) -> Vec<MemoryMeasurementKind> {
        match self {
            // Inference requires cross-process physical VRAM measurements (direct free or
            // system-wide usage subtraction); OS per-process budgets and capacity-only are insufficient.
            Self::Inference => vec![
                MemoryMeasurementKind::direct_free,
                MemoryMeasurementKind::computed_from_usage,
            ],
            // Hardware video encoding tolerates OS allocation budgets in addition to direct/usage.
            Self::Encoding => vec![
                MemoryMeasurementKind::direct_free,
                MemoryMeasurementKind::computed_from_usage,
                MemoryMeasurementKind::os_budget,
            ],
            Self::Build => Vec::new(),
        }
    }
}

impl fmt::Display for WorkloadProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Declarative, read-only workload placement requirements evaluated across a host or fleet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadSpec {
    pub profile: WorkloadProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_vram_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_ram_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_cpu_cores: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_disk_mb: Option<u64>,
    /// Expected wall-clock runtime starting at evaluation, independent of evidence age.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    /// Whether the workload can split VRAM across multiple GPUs on one host (default: `false`).
    #[serde(default)]
    pub allow_multi_gpu_split: bool,
    /// Whether peers must hold verified Koi identity (`CardTrust::Verified`, default: `true`).
    #[serde(default = "default_true_flag")]
    pub require_verified: bool,
    /// Maximum evidence age in seconds before measurements are rejected as stale.
    #[serde(default = "default_max_age_secs")]
    pub max_evidence_age_secs: u64,
    /// Permissible GPU VRAM measurement kinds accepted as proof of free headroom.
    #[serde(default)]
    pub permissible_gpu_scopes: Vec<MemoryMeasurementKind>,
}

fn default_true_flag() -> bool {
    true
}

fn default_max_age_secs() -> u64 {
    DEFAULT_WORKLOAD_MAX_EVIDENCE_AGE_SECS
}

impl WorkloadSpec {
    /// Builds a default [`WorkloadSpec`] for the given [`WorkloadProfile`].
    pub fn for_profile(profile: WorkloadProfile) -> Self {
        let (min_vram_mb, min_ram_mb, min_cpu_cores, min_disk_mb) = match profile {
            WorkloadProfile::Inference => (Some(8 * 1024), Some(16 * 1024), None, None),
            WorkloadProfile::Encoding => (Some(2 * 1024), Some(4 * 1024), None, None),
            WorkloadProfile::Build => (None, Some(8 * 1024), Some(4), Some(10 * 1024)),
        };
        Self {
            profile,
            min_vram_mb,
            min_ram_mb,
            min_cpu_cores,
            min_disk_mb,
            duration_secs: None,
            allow_multi_gpu_split: false,
            require_verified: true,
            max_evidence_age_secs: DEFAULT_WORKLOAD_MAX_EVIDENCE_AGE_SECS,
            permissible_gpu_scopes: profile.default_permissible_gpu_scopes(),
        }
    }
}

/// Comparable capacity evidence for a single device or an explicitly allowed aggregate.
/// The caller validates measurement scope before using the free-space rule.
#[derive(Clone, Debug, Default, Queryable)]
pub struct WorkloadCapacity {
    pub total_mb: u64,
    pub available_mb: u64,
}

impl WorkloadCapacity {
    pub fn installed(required: u64) -> Rule<Self> {
        Self::rule(|c| c.total_mb >= required)
    }

    pub fn sufficient(required: u64) -> Rule<Self> {
        Self::rule(|c| c.total_mb >= required && c.available_mb >= required)
    }
}

/// Build once per request, then apply the same thresholds to every peer.
/// Keep installed capacity and live headroom separate for the two failure reasons.
struct CapacityRules {
    installed: Rule<WorkloadCapacity>,
    sufficient: Rule<WorkloadCapacity>,
}

impl CapacityRules {
    fn new(required: Option<u64>) -> Self {
        let required = required.unwrap_or_default();
        Self {
            installed: WorkloadCapacity::installed(required),
            sufficient: WorkloadCapacity::sufficient(required),
        }
    }

    fn installed(&self, total_mb: u64) -> bool {
        self.installed
            .matches(&WorkloadCapacity {
                total_mb,
                ..Default::default()
            })
            .expect("integer capacity comparison")
    }

    fn sufficient(&self, total_mb: u64, available_mb: u64) -> bool {
        self.sufficient
            .matches(&WorkloadCapacity {
                total_mb,
                available_mb,
            })
            .expect("integer headroom comparison")
    }
}

/// Parses human-friendly capacity tokens (`12GiB`, `16GB`, `12288MiB`, `12288`, `20G`) into MiB.
pub fn parse_capacity_mb(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty capacity value".to_owned());
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let num_str = &trimmed[..split_idx];
    let unit_str = trimmed[split_idx..].trim().to_ascii_lowercase();
    if num_str.is_empty() {
        return Err(format!("invalid capacity `{raw}`: missing numeric value"));
    }
    let value: f64 = num_str
        .parse::<f64>()
        .map_err(|_| format!("invalid numeric capacity `{raw}`"))?;
    if !value.is_finite() || value < 0.0 {
        return Err(format!("capacity `{raw}` must be a non-negative number"));
    }

    let multiplier: f64 = match unit_str.as_str() {
        "" | "m" | "mb" | "mib" => 1.0,
        "g" | "gb" | "gib" => 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0,
        other => {
            return Err(format!(
                "unsupported capacity unit `{other}` in `{raw}` (expected MiB, GiB, TiB, MB, GB, TB)"
            ));
        }
    };
    Ok((value * multiplier).round() as u64)
}

/// Suitability decision reached for one candidate host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadDecision {
    Recommend,
    Eligible,
    Busy,
    InsufficientPerDevice,
    Unsupported,
    Unknown,
    Excluded,
}

impl WorkloadDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recommend => "recommend",
            Self::Eligible => "eligible",
            Self::Busy => "busy",
            Self::InsufficientPerDevice => "insufficient_per_device",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
            Self::Excluded => "excluded",
        }
    }

    fn sort_group(self) -> u8 {
        match self {
            Self::Recommend => 0,
            Self::Eligible => 1,
            Self::Busy => 2,
            Self::InsufficientPerDevice => 3,
            Self::Unsupported => 4,
            Self::Unknown => 5,
            Self::Excluded => 6,
        }
    }
}

impl fmt::Display for WorkloadDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Machine-readable reason codes explaining every inclusion, exclusion, warning, or uncertainty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadReasonCode {
    ThermalCritical,
    ThermalThrottled,
    ThermalWarm,
    RuntimeInsufficient,
    RuntimeUnknown,
    ScheduledInterruption,
    PowerHold,
    PowerReview,
    PowerUnknown,
    EligibleBestCandidate,
    EligibleRunnerUp,
    UnrelatedHealthWarningNoted,
    VramCurrentlyBusy,
    RamCurrentlyBusy,
    DiskCurrentlyBusy,
    InsufficientPerDeviceVram,
    InsufficientInstalledRam,
    InsufficientCpuCores,
    InsufficientInstalledDisk,
    NoCompatibleAccelerator,
    EvidenceStaleRefreshTimedOut,
    EvidenceStale,
    RefreshFailed,
    ObservationCoverageIncomplete,
    VramCapacityOnlyUnmeasured,
    VramMeasurementScopeInsufficient,
    TrustPolicyUnverified,
    PolicyDenied,
}

impl WorkloadReasonCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThermalCritical => "thermal_critical",
            Self::ThermalThrottled => "thermal_throttled",
            Self::ThermalWarm => "thermal_warm",
            Self::RuntimeInsufficient => "runtime_insufficient",
            Self::RuntimeUnknown => "runtime_unknown",
            Self::ScheduledInterruption => "scheduled_interruption",
            Self::PowerHold => "power_hold",
            Self::PowerReview => "power_review",
            Self::PowerUnknown => "power_unknown",
            Self::EligibleBestCandidate => "eligible_best_candidate",
            Self::EligibleRunnerUp => "eligible_runner_up",
            Self::UnrelatedHealthWarningNoted => "unrelated_health_warning_noted",
            Self::VramCurrentlyBusy => "vram_currently_busy",
            Self::RamCurrentlyBusy => "ram_currently_busy",
            Self::DiskCurrentlyBusy => "disk_currently_busy",
            Self::InsufficientPerDeviceVram => "insufficient_per_device_vram",
            Self::InsufficientInstalledRam => "insufficient_installed_ram",
            Self::InsufficientCpuCores => "insufficient_cpu_cores",
            Self::InsufficientInstalledDisk => "insufficient_installed_disk",
            Self::NoCompatibleAccelerator => "no_compatible_accelerator",
            Self::EvidenceStaleRefreshTimedOut => "evidence_stale_refresh_timed_out",
            Self::EvidenceStale => "evidence_stale",
            Self::RefreshFailed => "refresh_failed",
            Self::ObservationCoverageIncomplete => "observation_coverage_incomplete",
            Self::VramCapacityOnlyUnmeasured => "vram_capacity_only_unmeasured",
            Self::VramMeasurementScopeInsufficient => "vram_measurement_scope_insufficient",
            Self::TrustPolicyUnverified => "trust_policy_unverified",
            Self::PolicyDenied => "policy_denied",
        }
    }
}

impl fmt::Display for WorkloadReasonCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Only the placement projection of power.readiness is carried to callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadReadiness {
    Clear,
    Review,
    Unknown,
    Hold,
}

impl WorkloadReadiness {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Review => "review",
            Self::Unknown => "unknown",
            Self::Hold => "hold",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkloadPower {
    #[serde(default)]
    pub continuity: Option<String>,
    #[serde(default)]
    pub supply: Option<String>,
    #[serde(default)]
    pub reserve: Option<String>,
    #[serde(default)]
    pub workload_conditions: Option<String>,
    pub workload: WorkloadReadiness,
    pub workload_reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_thermal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temperature_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_headroom_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_thermal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temperature_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_headroom_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_thermal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_temperature_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_headroom_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_health_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_watts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_critical: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_to_full_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_wh: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_wh: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_wh: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_present: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_remaining_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_action_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_only_hold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reboot_required: Option<bool>,
    pub observed_at_ms: u64,
}

impl WorkloadPower {
    pub fn from_readiness(row: crate::PowerReadiness) -> Option<Self> {
        let workload = match row.workload.as_str() {
            "clear" => WorkloadReadiness::Clear,
            "review" => WorkloadReadiness::Review,
            "unknown" => WorkloadReadiness::Unknown,
            "hold" => WorkloadReadiness::Hold,
            _ => return None,
        };
        Some(Self {
            workload,
            workload_reason: row.workload_reason,
            continuity: row.continuity,
            supply: row.supply,
            reserve: row.reserve,
            workload_conditions: row.workload_conditions,

            cpu_thermal: row.cpu_thermal,
            cpu_temperature_c: row.cpu_temperature_c,
            cpu_headroom_c: row.cpu_headroom_c,
            gpu_thermal: row.gpu_thermal,
            gpu_temperature_c: row.gpu_temperature_c,
            gpu_headroom_c: row.gpu_headroom_c,
            zone_thermal: row.zone_thermal,
            zone_temperature_c: row.zone_temperature_c,
            zone_headroom_c: row.zone_headroom_c,
            battery_count: row.battery_count,
            battery_health_percent: row.battery_health_percent,
            battery_watts: row.battery_watts,
            battery_critical: row.battery_critical,
            time_to_full_minutes: row.time_to_full_minutes,
            energy_wh: row.energy_wh,
            full_wh: row.full_wh,
            design_wh: row.design_wh,
            cycle_count: row.cycle_count,
            battery_percent: row.battery_percent,
            observed_at_ms: row.observed_at_ms,
            source: row.source,
            battery_state: row.battery_state,
            battery_present: row.battery_present,
            time_remaining_minutes: row.time_remaining_minutes,
            pending_action: row.pending_action,
            pending_action_at_ms: row.pending_action_at_ms,
            schedule_only_hold: row.schedule_only_hold,
            reboot_required: row.reboot_required,
        })
    }
}

impl crate::ThermalPressure {
    fn assess(p: &WorkloadPower, gpu: bool) -> Option<Self> {
        let signals = [
            ("cpu", &p.cpu_thermal, p.cpu_temperature_c, p.cpu_headroom_c),
            (
                "zone",
                &p.zone_thermal,
                p.zone_temperature_c,
                p.zone_headroom_c,
            ),
            ("gpu", &p.gpu_thermal, p.gpu_temperature_c, p.gpu_headroom_c),
        ];
        Self::dominant(
            signals
                .into_iter()
                .filter(|(kind, ..)| gpu || *kind != "gpu")
                .filter_map(|(kind, state, temp, margin)| {
                    Some((kind, state.as_deref()?, temp?, margin))
                }),
        )
    }
}

/// Power evidence for the requested duration, independent of resource eligibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStatus {
    NoKnownLimit,
    EstimatedFit,
    Insufficient,
    Interrupted,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadWindow {
    pub status: RuntimeStatus,
    pub reason: String,
    pub battery_remaining_secs: Option<u64>,
    pub action_in_secs: Option<u64>,
}

impl WorkloadWindow {
    fn assess(power: Option<&WorkloadPower>, required: u64, now_ms: u64) -> Self {
        let mut window = Self {
            status: RuntimeStatus::Unknown,
            reason: "Fresh power evidence unavailable.".into(),
            battery_remaining_secs: None,
            action_in_secs: None,
        };
        let Some(p) = power else { return window };
        // Never credit a future-dated sample with additional runtime. Treat a
        // coincident deadline as an interruption, including overdue actions.
        let at = now_ms.max(p.observed_at_ms);
        if let Some(deadline) = p.pending_action_at_ms {
            let left = deadline.saturating_sub(at);
            window.action_in_secs = Some(left / 1000);
            if left <= required.saturating_mul(1000) {
                window.status = RuntimeStatus::Interrupted;
                window.reason = format!(
                    "Scheduled power action in {}s, at or before job completion.",
                    left / 1000
                );
                return window;
            }
        } else if p.pending_action.is_some() {
            window.reason = "A power action is pending with no confirmed deadline.".into();
            return window;
        }
        let draining = matches!(p.reserve.as_deref(), Some("draining" | "critical"))
            || crate::conditions::draining(p.source.as_deref(), p.battery_state.as_deref());
        if draining {
            let Some(seconds) = p.time_remaining_minutes.and_then(|m| m.checked_mul(60)) else {
                window.reason = "On battery without a runtime estimate.".into();
                return window;
            };
            let left = seconds.saturating_sub((at - p.observed_at_ms).div_ceil(1000));
            window.battery_remaining_secs = Some(left);
            if left <= required {
                window.status = RuntimeStatus::Insufficient;
                window.reason = format!(
                    "Estimated battery runtime of {left}s leaves no margin for {required}s."
                );
                return window;
            }
            window.status = RuntimeStatus::EstimatedFit;
            window.reason = format!(
                "Estimated battery margin of {}s at current draw.",
                left - required
            );
        } else if p.source.as_deref() == Some("external") || p.battery_present == Some(false) {
            window.status = RuntimeStatus::NoKnownLimit;
            window.reason = if p.source.as_deref() == Some("external") {
                "External power reported.".into()
            } else {
                "No system battery detected.".into()
            };
        } else {
            window.reason = "No confirmed power supply or battery runtime.".into();
            return window;
        }
        if p.reboot_required.is_none() {
            window.status = RuntimeStatus::Unknown;
            window.reason = "Scheduled power status unavailable.".into();
        } else if let Some(left) = window.action_in_secs {
            window.reason.push_str(&format!(
                " Power action follows the job by {}s.",
                left - required
            ));
        }
        window
    }
}

/// Fresh or cached per-peer evidence supplied to the pure workload evaluator.
#[derive(Clone, Debug)]
pub struct PeerWorkloadEvidence {
    pub card: MachineCard,
    pub power: Option<WorkloadPower>,
    /// Timestamp (Unix ms) when the telemetry evidence was observed (if known).
    pub observed_at_ms: Option<u64>,
    /// True when a fresh live refresh succeeded during this evaluation.
    pub refreshed: bool,
    /// Structured error when a live refresh was attempted and failed.
    pub refresh_error: Option<(FleetFailureKind, String)>,
    /// Live memory pools (DRAM + per-GPU VRAM with measurement provenance).
    pub memory_pools: Option<Vec<MemoryPool>>,
    /// Live storage volumes (when required by the profile, e.g. `build`).
    pub storage_volumes: Option<Vec<StorageVolume>>,
    /// Optional host doctor findings (so unrelated peripheral warnings are surfaced cleanly).
    pub anomalies: Vec<AnomalyFinding>,
}

/// Complete explainable suitability verdict for one host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkloadCandidateEvaluation {
    pub host: String,
    pub decision: WorkloadDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal: Option<crate::ThermalPressure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_pressure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WorkloadWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<WorkloadPower>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<usize>,
    pub reason_codes: Vec<WorkloadReasonCode>,
    pub explanation: String,
    pub trust: CardTrust,
    pub health: CardHealth,
    pub coverage: CoverageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_observed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_age_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_gpu_adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_gpu_total_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_gpu_available_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_gpu_measurement_kind: Option<MemoryMeasurementKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dram_available_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dram_total_mb: Option<u64>,
    pub cpu_cores: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_available_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unrelated_warnings: Vec<String>,
}

/// Read-only fleet workload recommendation report returned by CLI, HTTP, MCP, and Console.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkloadRecommendationReport {
    pub target: String,
    pub spec: WorkloadSpec,
    /// Always `true` — recommendations never reserve, launch, install, or mutate host state.
    pub read_only: bool,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_host: Option<String>,
    pub summary: String,
    pub fleet_coverage: ObservationCoverage,
    pub candidates: Vec<WorkloadCandidateEvaluation>,
}

fn fmt_gib(mb: u64) -> String {
    if mb.is_multiple_of(1024) {
        format!("{} GiB", mb / 1024)
    } else {
        format!("{:.1} GiB", mb as f64 / 1024.0)
    }
}

fn format_unrelated_warnings(card: &MachineCard, anomalies: &[AnomalyFinding]) -> Vec<String> {
    let mut warnings = Vec::new();
    for a in anomalies {
        let domain = a.domain.to_ascii_lowercase();
        if domain != "memory" && domain != "gpu" {
            warnings.push(format!("{}:{} ({})", a.domain, a.code, a.summary));
        }
    }
    if warnings.is_empty() && card.health == CardHealth::Attention && card.anomalies > 0 {
        warnings.push(format!(
            "host reports {} non-blocking anomaly warning(s) outside workload requirements",
            card.anomalies
        ));
    }
    warnings
}

#[derive(Clone, Debug)]
struct EligibleScore {
    idx: usize,
    host: String,
    power_tier: u8,
    warm: bool,
    vram_avail_mb: u64,
    dram_avail_mb: u64,
    cpu_cores: u64,
    disk_avail_mb: u64,
    anomalies: u64,
}

/// Pure, deterministic workload suitability evaluator with explicit clock (`now_ms`).
///
/// Enforces:
/// 1. Trust policy verification (`CardTrust::Verified` when `spec.require_verified`).
/// 2. Live refresh error & evidence age limits (`max_evidence_age_secs`).
/// 3. Per-device VRAM capacity (unless `spec.allow_multi_gpu_split == true`) and permissible
///    [`MemoryMeasurementKind`] scopes (never treating `capacity_only` as free VRAM).
/// 4. DRAM, CPU core, and writable disk requirements.
/// 5. Unrelated health warning preservation (e.g., an audio anomaly does not disqualify a fresh,
///    verified GPU host for inference).
/// 6. Deterministic profile-specific ranking with lexicographical `host` ascending tie-breaker.
pub fn evaluate_workload_recommendations(
    target: impl Into<String>,
    spec: WorkloadSpec,
    now_ms: u64,
    peers: Vec<PeerWorkloadEvidence>,
) -> WorkloadRecommendationReport {
    let target = target.into();
    let mut candidates = Vec::with_capacity(peers.len());
    let mut observations = Vec::with_capacity(peers.len());
    let mut eligible_scores = Vec::new();
    let vram = CapacityRules::new(spec.min_vram_mb);
    let ram = CapacityRules::new(spec.min_ram_mb);
    let disk = CapacityRules::new(spec.min_disk_mb);
    let min_cores = spec.min_cpu_cores.unwrap_or_default();
    let cpu = MachineCard::rule(|card| card.cpu_cores >= min_cores);

    for peer in peers {
        let host = peer.card.id.clone();
        let evidence_age_secs = peer
            .observed_at_ms
            .map(|obs| now_ms.saturating_sub(obs) / 1000);
        let unrelated_warnings = format_unrelated_warnings(&peer.card, &peer.anomalies);

        let mut eval = WorkloadCandidateEvaluation {
            host: host.clone(),
            decision: WorkloadDecision::Unknown,
            rank: None,
            thermal: None,
            memory_pressure: None,
            window: None,
            power: None,
            reason_codes: Vec::new(),
            explanation: String::new(),
            trust: peer.card.trust,
            health: peer.card.health,
            coverage: peer.card.coverage,
            evidence_observed_at_ms: peer.observed_at_ms,
            evidence_age_secs,
            best_gpu_adapter: None,
            best_gpu_total_mb: None,
            best_gpu_available_mb: None,
            best_gpu_measurement_kind: None,
            dram_available_mb: None,
            dram_total_mb: Some(peer.card.dram_mb),
            cpu_cores: peer.card.cpu_cores,
            disk_available_mb: None,
            unrelated_warnings: unrelated_warnings.clone(),
        };

        // Extract observed DRAM & disk stats whenever available for transparency.
        let dram_pool = peer
            .memory_pools
            .as_ref()
            .and_then(|pools| pools.iter().find(|p| p.medium == MemoryMedium::dram));
        if let Some(dram) = dram_pool {
            eval.dram_total_mb = Some(dram.total_mb);
            if crate::conditions::measured_dram(dram) {
                eval.dram_available_mb = Some(dram.available_mb);
            }
        }
        let best_disk_pool = peer.storage_volumes.as_ref().and_then(|vols| {
            vols.iter()
                .filter(|v| !v.readonly)
                .max_by_key(|v| (v.available_mb, v.total_mb))
        });
        if let Some(vol) = best_disk_pool {
            eval.disk_available_mb = Some(vol.available_mb);
        }

        // 1. Trust policy gate (always evaluated first — untrusted peers are never recommended).
        if spec.require_verified && peer.card.trust != CardTrust::Verified {
            eval.decision = WorkloadDecision::Excluded;
            eval.reason_codes
                .push(WorkloadReasonCode::TrustPolicyUnverified);
            eval.explanation = format!(
                "excluded by trust policy: peer identity is `{}` (verified Koi mesh identity required)",
                peer.card.trust.as_str()
            );
            observations.push(SourceObservation::unavailable(
                host,
                "workload.trust_policy",
                now_ms,
                None,
                "peer identity is unverified",
            ));
            candidates.push(eval);
            continue;
        }

        // Older peers and denied, malformed or stale observations cannot claim clearance.
        // Allow small clock skew and collection time relative to the start of this query.
        eval.power = peer.power.filter(|p| {
            peer.card.trust == CardTrust::Verified
                && p.observed_at_ms != 0
                && p.observed_at_ms <= now_ms.saturating_add(60_000)
                && now_ms.saturating_sub(p.observed_at_ms)
                    <= spec.max_evidence_age_secs.saturating_mul(1000)
                && !p.workload_reason.trim().is_empty()
        });

        eval.thermal = eval
            .power
            .as_ref()
            .and_then(|p| crate::ThermalPressure::assess(p, spec.profile.requires_gpu()));
        eval.window = spec
            .duration_secs
            .map(|seconds| WorkloadWindow::assess(eval.power.as_ref(), seconds, now_ms));

        // 2. Refresh error & evidence freshness checks.
        if let Some((kind, ref err_msg)) = peer.refresh_error {
            match kind {
                FleetFailureKind::PolicyDenied => {
                    eval.decision = WorkloadDecision::Excluded;
                    eval.reason_codes.push(WorkloadReasonCode::PolicyDenied);
                    eval.explanation = format!("excluded by peer policy: {err_msg}");
                    observations.push(SourceObservation::unavailable(
                        host,
                        "workload.refresh",
                        now_ms,
                        None,
                        err_msg.clone(),
                    ));
                }
                FleetFailureKind::Timeout => {
                    eval.decision = WorkloadDecision::Unknown;
                    let is_stale =
                        evidence_age_secs.is_none_or(|age| age > spec.max_evidence_age_secs);
                    if is_stale {
                        eval.reason_codes
                            .push(WorkloadReasonCode::EvidenceStaleRefreshTimedOut);
                        let age_desc = evidence_age_secs
                            .map(|a| format!("{a}s old (limit {}s)", spec.max_evidence_age_secs))
                            .unwrap_or_else(|| "no recent sample".to_owned());
                        eval.explanation = format!(
                            "unknown: last measurement expired ({age_desc}) and live refresh timed out ({err_msg})"
                        );
                        observations.push(SourceObservation::stale(
                            host,
                            "workload.refresh",
                            0,
                            peer.observed_at_ms.unwrap_or(0),
                            None,
                            format!("stale evidence ({age_desc}); refresh timed out"),
                        ));
                    } else {
                        eval.reason_codes.push(WorkloadReasonCode::RefreshFailed);
                        eval.explanation =
                            format!("unknown: live evidence refresh timed out ({err_msg})");
                        observations.push(SourceObservation::unavailable(
                            host,
                            "workload.refresh",
                            now_ms,
                            None,
                            err_msg.clone(),
                        ));
                    }
                }
                _ => {
                    eval.decision = WorkloadDecision::Unknown;
                    eval.reason_codes.push(WorkloadReasonCode::RefreshFailed);
                    eval.explanation =
                        format!("unknown: live evidence refresh failed ({kind}: {err_msg})");
                    observations.push(SourceObservation::unavailable(
                        host,
                        "workload.refresh",
                        now_ms,
                        None,
                        format!("{kind}: {err_msg}"),
                    ));
                }
            }
            candidates.push(eval);
            continue;
        }

        if let Some(age) = evidence_age_secs {
            if age > spec.max_evidence_age_secs {
                eval.decision = WorkloadDecision::Unknown;
                eval.reason_codes.push(WorkloadReasonCode::EvidenceStale);
                eval.explanation = format!(
                    "unknown: observation evidence is stale ({age}s old, limit {}s)",
                    spec.max_evidence_age_secs
                );
                observations.push(SourceObservation::stale(
                    host,
                    "workload.evidence",
                    0,
                    peer.observed_at_ms.unwrap_or(0),
                    None,
                    format!(
                        "evidence age {age}s exceeds limit {}s",
                        spec.max_evidence_age_secs
                    ),
                ));
                candidates.push(eval);
                continue;
            }
        } else if !peer.refreshed {
            // Check conclusive hardware absence even when card-pruned without live refresh.
            if spec.profile.requires_gpu()
                && can_conclusively_prune_peer_for_vram(&peer.card).is_some()
            {
                eval.decision = WorkloadDecision::Unsupported;
                eval.reason_codes
                    .push(WorkloadReasonCode::NoCompatibleAccelerator);
                eval.explanation =
                    "unsupported: confirmed absence of a compatible GPU accelerator (vram_mb=0, complete card coverage)"
                        .to_owned();
                observations.push(SourceObservation::available(
                    host,
                    "workload.card_capability",
                    1,
                    now_ms,
                    None,
                ));
                candidates.push(eval);
                continue;
            }
            eval.decision = WorkloadDecision::Unknown;
            eval.reason_codes
                .push(WorkloadReasonCode::ObservationCoverageIncomplete);
            eval.explanation =
                "unknown: observation timestamp unavailable and live refresh did not run"
                    .to_owned();
            observations.push(SourceObservation::unavailable(
                host,
                "workload.evidence",
                now_ms,
                None,
                "missing observation timestamp",
            ));
            candidates.push(eval);
            continue;
        }

        if peer.card.trust == CardTrust::Verified {
            eval.memory_pressure = Some(crate::conditions::memory_pressure(dram_pool).state);
        }
        // 3. GPU / VRAM checks (for GPU-requiring profiles or explicit min_vram_mb).
        let req_vram_mb = spec.min_vram_mb.unwrap_or(0);
        let mut chosen_vram_avail: u64 = 0;

        if spec.profile.requires_gpu() || req_vram_mb > 0 {
            let vram_pools: Vec<&MemoryPool> = peer
                .memory_pools
                .as_ref()
                .map(|pools| {
                    pools
                        .iter()
                        .filter(|p| p.medium == MemoryMedium::vram)
                        .collect()
                })
                .unwrap_or_default();

            if vram_pools.is_empty() {
                if (peer.memory_pools.is_some() && peer.card.coverage == CoverageState::Available)
                    || can_conclusively_prune_peer_for_vram(&peer.card).is_some()
                {
                    eval.decision = WorkloadDecision::Unsupported;
                    eval.reason_codes
                        .push(WorkloadReasonCode::NoCompatibleAccelerator);
                    eval.explanation = format!(
                        "unsupported: confirmed absence of a compatible GPU accelerator for `{}`",
                        spec.profile
                    );
                    observations.push(SourceObservation::available(
                        host,
                        "workload.memory",
                        1,
                        peer.observed_at_ms.unwrap_or(now_ms),
                        None,
                    ));
                } else {
                    eval.decision = WorkloadDecision::Unknown;
                    eval.reason_codes
                        .push(WorkloadReasonCode::ObservationCoverageIncomplete);
                    eval.explanation =
                        "unknown: GPU memory inventory could not be conclusively verified"
                            .to_owned();
                    observations.push(SourceObservation::unavailable(
                        host,
                        "workload.memory",
                        now_ms,
                        None,
                        "incomplete GPU memory observation",
                    ));
                }
                candidates.push(eval);
                continue;
            }

            // Record the largest installed single GPU for transparent reporting.
            if let Some(largest) = vram_pools
                .iter()
                .copied()
                .max_by_key(|p| (p.total_mb, p.available_measured, p.available_mb))
            {
                eval.best_gpu_adapter = Some(largest.adapter.clone());
                eval.best_gpu_total_mb = Some(largest.total_mb);
                eval.best_gpu_available_mb =
                    largest.available_measured.then_some(largest.available_mb);
                eval.best_gpu_measurement_kind = Some(largest.measurement_kind);
            }

            let measured = |p: &MemoryPool| {
                p.available_measured
                    && (spec.permissible_gpu_scopes.is_empty()
                        || spec.permissible_gpu_scopes.contains(&p.measurement_kind))
            };
            // Measured availability is a lower bound. Only call the machine
            // busy if even the most optimistic unmeasured device cannot help.
            let bound = |optimistic: bool| {
                let free = vram_pools.iter().map(|p| {
                    if measured(p) {
                        p.available_mb.min(p.total_mb)
                    } else if optimistic {
                        p.total_mb
                    } else {
                        0
                    }
                });
                if spec.allow_multi_gpu_split {
                    free.fold(0u64, u64::saturating_add)
                } else {
                    free.max().unwrap_or_default()
                }
            };
            let observed = bound(false);
            let any_measured = vram_pools.iter().any(|p| measured(p));
            let installed_total = vram_pools
                .iter()
                .fold(0u64, |n, p| n.saturating_add(p.total_mb));
            // A profile can require a GPU without setting a minimum VRAM size.
            // In that case a zero lower bound alone is not a measurement.
            if (!any_measured || observed < req_vram_mb) && bound(true) >= req_vram_mb {
                eval.decision = WorkloadDecision::Unknown;
                let capacity_only = vram_pools.iter().any(|p| {
                    (spec.allow_multi_gpu_split || vram.installed(p.total_mb))
                        && p.measurement_kind == MemoryMeasurementKind::capacity_only
                });
                eval.reason_codes.push(if capacity_only {
                    WorkloadReasonCode::VramCapacityOnlyUnmeasured
                } else {
                    WorkloadReasonCode::VramMeasurementScopeInsufficient
                });
                eval.explanation = "unknown: live VRAM availability is not proven for every potentially sufficient placement".into();
                observations.push(SourceObservation::unavailable(
                    host,
                    "workload.memory",
                    peer.observed_at_ms.unwrap_or(now_ms),
                    None,
                    eval.explanation.clone(),
                ));
                candidates.push(eval);
                continue;
            }

            if !spec.allow_multi_gpu_split {
                // Single-device capacity check: two 8 GiB GPUs CANNOT satisfy 12 GiB!
                let capable_devices: Vec<&MemoryPool> = vram_pools
                    .iter()
                    .copied()
                    .filter(|p| vram.installed(p.total_mb))
                    .collect();

                if capable_devices.is_empty() {
                    let max_dev_total = vram_pools.iter().map(|p| p.total_mb).max().unwrap_or(0);
                    let sum_total = installed_total;
                    eval.decision = WorkloadDecision::InsufficientPerDevice;
                    eval.reason_codes
                        .push(WorkloadReasonCode::InsufficientPerDeviceVram);
                    eval.explanation = format!(
                        "insufficient per device: largest single GPU has {} installed (aggregate {} across {} GPU(s)), but `{}` requires {} on one device",
                        fmt_gib(max_dev_total),
                        fmt_gib(sum_total),
                        vram_pools.len(),
                        spec.profile,
                        fmt_gib(req_vram_mb),
                    );
                    observations.push(SourceObservation::available(
                        host,
                        "workload.memory",
                        vram_pools.len(),
                        peer.observed_at_ms.unwrap_or(now_ms),
                        None,
                    ));
                    candidates.push(eval);
                    continue;
                }

                // Filter capable devices to those with permissible measured VRAM scopes.
                let measured_devices: Vec<&MemoryPool> = capable_devices
                    .iter()
                    .copied()
                    .filter(|p| measured(p))
                    .collect();

                // Choose the capable measured GPU with the highest available VRAM.
                let best_gpu = measured_devices
                    .into_iter()
                    .max_by(|a, b| {
                        a.available_mb
                            .cmp(&b.available_mb)
                            .then_with(|| a.total_mb.cmp(&b.total_mb))
                            .then_with(|| b.id.cmp(&a.id))
                    })
                    .expect("measured_devices is non-empty");

                eval.best_gpu_adapter = Some(best_gpu.adapter.clone());
                eval.best_gpu_total_mb = Some(best_gpu.total_mb);
                eval.best_gpu_available_mb = Some(best_gpu.available_mb);
                eval.best_gpu_measurement_kind = Some(best_gpu.measurement_kind);

                if !vram.sufficient(best_gpu.total_mb, best_gpu.available_mb) {
                    eval.decision = WorkloadDecision::Busy;
                    eval.reason_codes
                        .push(WorkloadReasonCode::VramCurrentlyBusy);
                    eval.explanation = format!(
                        "busy: {} has {} installed but only {} free VRAM (requires {})",
                        best_gpu.adapter,
                        fmt_gib(best_gpu.total_mb),
                        fmt_gib(best_gpu.available_mb),
                        fmt_gib(req_vram_mb),
                    );
                    observations.push(SourceObservation::available(
                        host,
                        "workload.memory",
                        vram_pools.len(),
                        peer.observed_at_ms.unwrap_or(now_ms),
                        None,
                    ));
                    candidates.push(eval);
                    continue;
                }
                chosen_vram_avail = best_gpu.available_mb;
            } else {
                // Multi-GPU split explicitly allowed by caller/profile.
                let total_installed = installed_total;
                if !vram.installed(total_installed) {
                    eval.decision = WorkloadDecision::InsufficientPerDevice;
                    eval.reason_codes
                        .push(WorkloadReasonCode::InsufficientPerDeviceVram);
                    eval.explanation = format!(
                        "insufficient VRAM: aggregate {} installed across {} GPU(s) is below {}",
                        fmt_gib(total_installed),
                        vram_pools.len(),
                        fmt_gib(req_vram_mb),
                    );
                    observations.push(SourceObservation::available(
                        host,
                        "workload.memory",
                        vram_pools.len(),
                        peer.observed_at_ms.unwrap_or(now_ms),
                        None,
                    ));
                    candidates.push(eval);
                    continue;
                }
                let measured_sum = observed;
                if !vram.sufficient(total_installed, measured_sum) {
                    eval.decision = WorkloadDecision::Busy;
                    eval.reason_codes
                        .push(WorkloadReasonCode::VramCurrentlyBusy);
                    eval.explanation = format!(
                        "busy: aggregate free VRAM {} is below required {}",
                        fmt_gib(measured_sum),
                        fmt_gib(req_vram_mb),
                    );
                    observations.push(SourceObservation::available(
                        host,
                        "workload.memory",
                        vram_pools.len(),
                        peer.observed_at_ms.unwrap_or(now_ms),
                        None,
                    ));
                    candidates.push(eval);
                    continue;
                }
                chosen_vram_avail = measured_sum;
            }
        }

        // 4. System DRAM requirement check.
        if let Some(req_ram_mb) = spec.min_ram_mb.filter(|&r| r > 0) {
            let Some(dram) = dram_pool else {
                eval.decision = WorkloadDecision::Unknown;
                eval.reason_codes
                    .push(WorkloadReasonCode::ObservationCoverageIncomplete);
                eval.explanation = "unknown: live DRAM pool observation missing".to_owned();
                observations.push(SourceObservation::unavailable(
                    host,
                    "workload.memory",
                    now_ms,
                    None,
                    "missing DRAM pool",
                ));
                candidates.push(eval);
                continue;
            };
            if !ram.installed(dram.total_mb) {
                eval.decision = WorkloadDecision::InsufficientPerDevice;
                eval.reason_codes
                    .push(WorkloadReasonCode::InsufficientInstalledRam);
                eval.explanation = format!(
                    "insufficient RAM: host has {} installed (requires {})",
                    fmt_gib(dram.total_mb),
                    fmt_gib(req_ram_mb),
                );
                observations.push(SourceObservation::available(
                    host,
                    "workload.memory",
                    1,
                    peer.observed_at_ms.unwrap_or(now_ms),
                    None,
                ));
                candidates.push(eval);
                continue;
            }
            if !crate::conditions::measured_dram(dram) {
                eval.decision = WorkloadDecision::Unknown;
                eval.reason_codes
                    .push(WorkloadReasonCode::ObservationCoverageIncomplete);
                eval.explanation = "unknown: host DRAM free headroom is unmeasured".to_owned();
                observations.push(SourceObservation::unavailable(
                    host,
                    "workload.memory",
                    peer.observed_at_ms.unwrap_or(now_ms),
                    None,
                    "DRAM free headroom unmeasured",
                ));
                candidates.push(eval);
                continue;
            }
            if !ram.sufficient(dram.total_mb, dram.available_mb) {
                eval.decision = WorkloadDecision::Busy;
                eval.reason_codes.push(WorkloadReasonCode::RamCurrentlyBusy);
                eval.explanation = format!(
                    "busy: host has {} RAM installed but only {} free (requires {})",
                    fmt_gib(dram.total_mb),
                    fmt_gib(dram.available_mb),
                    fmt_gib(req_ram_mb),
                );
                observations.push(SourceObservation::available(
                    host,
                    "workload.memory",
                    1,
                    peer.observed_at_ms.unwrap_or(now_ms),
                    None,
                ));
                candidates.push(eval);
                continue;
            }
        }

        // 5. CPU core requirement check (used by `build` or explicit `cores=N`).
        if let Some(req_cores) = spec.min_cpu_cores.filter(|&c| c > 0)
            && !cpu
                .matches(&peer.card)
                .expect("integer CPU core comparison")
        {
            eval.decision = WorkloadDecision::InsufficientPerDevice;
            eval.reason_codes
                .push(WorkloadReasonCode::InsufficientCpuCores);
            eval.explanation = format!(
                "insufficient CPU cores: host has {} core(s) (requires {})",
                peer.card.cpu_cores, req_cores
            );
            observations.push(SourceObservation::available(
                host,
                "workload.host",
                1,
                peer.observed_at_ms.unwrap_or(now_ms),
                None,
            ));
            candidates.push(eval);
            continue;
        }

        // 6. Writable disk space requirement check (used by `build` or explicit `disk=20GiB`).
        if let Some(req_disk_mb) = spec.min_disk_mb.filter(|&d| d > 0) {
            let Some(vol) = best_disk_pool else {
                eval.decision = WorkloadDecision::Unknown;
                eval.reason_codes
                    .push(WorkloadReasonCode::ObservationCoverageIncomplete);
                eval.explanation = "unknown: live writable storage observation missing".to_owned();
                observations.push(SourceObservation::unavailable(
                    host,
                    "workload.storage",
                    now_ms,
                    None,
                    "missing writable storage observation",
                ));
                candidates.push(eval);
                continue;
            };
            if !disk.installed(vol.total_mb) {
                eval.decision = WorkloadDecision::InsufficientPerDevice;
                eval.reason_codes
                    .push(WorkloadReasonCode::InsufficientInstalledDisk);
                eval.explanation = format!(
                    "insufficient disk capacity: largest writable volume has {} total (requires {})",
                    fmt_gib(vol.total_mb),
                    fmt_gib(req_disk_mb)
                );
                observations.push(SourceObservation::available(
                    host,
                    "workload.storage",
                    1,
                    peer.observed_at_ms.unwrap_or(now_ms),
                    None,
                ));
                candidates.push(eval);
                continue;
            }
            if !disk.sufficient(vol.total_mb, vol.available_mb) {
                eval.decision = WorkloadDecision::Busy;
                eval.reason_codes
                    .push(WorkloadReasonCode::DiskCurrentlyBusy);
                eval.explanation = format!(
                    "busy: largest writable volume `{}` has only {} free (requires {})",
                    vol.mount,
                    fmt_gib(vol.available_mb),
                    fmt_gib(req_disk_mb)
                );
                observations.push(SourceObservation::available(
                    host,
                    "workload.storage",
                    1,
                    peer.observed_at_ms.unwrap_or(now_ms),
                    None,
                ));
                candidates.push(eval);
                continue;
            }
        }

        // Keep hardware explanations primary. A later scheduled action can
        // become a review only if the source rules out every other hold.
        if let Some(window) = &eval.window {
            let issue = match window.status {
                RuntimeStatus::Interrupted => Some(WorkloadReasonCode::ScheduledInterruption),
                RuntimeStatus::Insufficient => Some(WorkloadReasonCode::RuntimeInsufficient),
                RuntimeStatus::Unknown => Some(WorkloadReasonCode::RuntimeUnknown),
                _ => None,
            };
            if let Some(code) = issue {
                eval.reason_codes.push(code);
                eval.explanation = window.reason.clone();
                if code == WorkloadReasonCode::RuntimeUnknown {
                    observations.push(SourceObservation::unavailable(
                        host,
                        "workload.runtime",
                        now_ms,
                        None,
                        window.reason.clone(),
                    ));
                } else {
                    eval.decision = WorkloadDecision::Excluded;
                    observations.push(SourceObservation::available(
                        host,
                        "workload.runtime",
                        1,
                        peer.observed_at_ms.unwrap_or(now_ms),
                        None,
                    ));
                }
                candidates.push(eval);
                continue;
            }
            if let Some(p) = &mut eval.power
                && p.workload == WorkloadReadiness::Hold
                && p.schedule_only_hold == Some(true)
                && p.pending_action.is_some()
                && window.action_in_secs.is_some()
            {
                p.workload = WorkloadReadiness::Review;
            }
        }

        // Keep hardware failures primary. Sleep and WoL never gate running work.
        let power_tier = match &eval.power {
            Some(WorkloadPower {
                workload: WorkloadReadiness::Hold,
                workload_reason,
                ..
            }) => {
                eval.decision = WorkloadDecision::Excluded;
                eval.reason_codes.push(WorkloadReasonCode::PowerHold);
                eval.explanation = format!("Power hold. {workload_reason}");
                observations.push(SourceObservation::available(
                    host,
                    "workload.power_hold",
                    1,
                    peer.observed_at_ms.unwrap_or(now_ms),
                    None,
                ));
                candidates.push(eval);
                continue;
            }
            Some(WorkloadPower {
                workload: WorkloadReadiness::Clear,
                ..
            }) => 0,
            Some(WorkloadPower {
                workload: WorkloadReadiness::Review,
                ..
            }) => {
                eval.reason_codes.push(WorkloadReasonCode::PowerReview);
                1
            }
            Some(WorkloadPower {
                workload: WorkloadReadiness::Unknown,
                ..
            })
            | None => {
                eval.reason_codes.push(WorkloadReasonCode::PowerUnknown);
                2
            }
        };
        let mut warm = false;
        if let Some(r) = &eval.thermal {
            match r.state.as_str() {
                "critical" | "throttled" => {
                    eval.decision = WorkloadDecision::Busy;
                    eval.reason_codes.push(if r.state == "critical" {
                        WorkloadReasonCode::ThermalCritical
                    } else {
                        WorkloadReasonCode::ThermalThrottled
                    });
                    eval.explanation = format!(
                        "{} thermal state {} at {:.1} °C. Recheck before placement.",
                        r.component, r.state, r.temperature_c
                    );
                    observations.push(SourceObservation::available(
                        host,
                        "workload.thermal",
                        1,
                        peer.observed_at_ms.unwrap_or(now_ms),
                        None,
                    ));
                    candidates.push(eval);
                    continue;
                }
                "warm" => {
                    warm = true;
                    eval.reason_codes.push(WorkloadReasonCode::ThermalWarm);
                }
                _ => {}
            }
        }
        eval.decision = WorkloadDecision::Eligible;
        if !eval.unrelated_warnings.is_empty() {
            eval.reason_codes
                .push(WorkloadReasonCode::UnrelatedHealthWarningNoted);
        }
        let dram_avail = eval.dram_available_mb.unwrap_or(0);
        let disk_avail = eval.disk_available_mb.unwrap_or(0);
        let idx = candidates.len();
        eligible_scores.push(EligibleScore {
            idx,
            host: host.clone(),
            power_tier,
            warm,
            vram_avail_mb: chosen_vram_avail,
            dram_avail_mb: dram_avail,
            cpu_cores: peer.card.cpu_cores,
            disk_avail_mb: disk_avail,
            anomalies: peer.card.anomalies,
        });
        observations.push(SourceObservation::available(
            host,
            "workload.eligible",
            1,
            peer.observed_at_ms.unwrap_or(now_ms),
            None,
        ));
        candidates.push(eval);
    }

    // Deterministic profile-specific ranking with stable lexicographical host tie-breaker.
    eligible_scores.sort_by(|a, b| {
        a.power_tier
            .cmp(&b.power_tier)
            .then_with(|| a.warm.cmp(&b.warm))
            .then_with(|| match spec.profile {
                WorkloadProfile::Inference => b
                    .vram_avail_mb
                    .cmp(&a.vram_avail_mb)
                    .then_with(|| b.dram_avail_mb.cmp(&a.dram_avail_mb))
                    .then_with(|| a.anomalies.cmp(&b.anomalies))
                    .then_with(|| a.host.cmp(&b.host)),
                WorkloadProfile::Encoding => b
                    .vram_avail_mb
                    .cmp(&a.vram_avail_mb)
                    .then_with(|| b.cpu_cores.cmp(&a.cpu_cores))
                    .then_with(|| b.dram_avail_mb.cmp(&a.dram_avail_mb))
                    .then_with(|| a.host.cmp(&b.host)),
                WorkloadProfile::Build => b
                    .cpu_cores
                    .cmp(&a.cpu_cores)
                    .then_with(|| b.dram_avail_mb.cmp(&a.dram_avail_mb))
                    .then_with(|| b.disk_avail_mb.cmp(&a.disk_avail_mb))
                    .then_with(|| a.host.cmp(&b.host)),
            })
    });

    let mut recommended_host = None;
    for (pos, scored) in eligible_scores.iter().enumerate() {
        let cand = &mut candidates[scored.idx];
        let rank = pos + 1;
        cand.rank = Some(rank);
        let warning_note = if cand.unrelated_warnings.is_empty() {
            String::new()
        } else {
            format!(
                "; noted {} unrelated warning(s): {}",
                cand.unrelated_warnings.len(),
                cand.unrelated_warnings.join("; ")
            )
        };
        let resource_detail = match spec.profile {
            WorkloadProfile::Inference | WorkloadProfile::Encoding => format!(
                "{} ({} free VRAM via {}), {} free RAM",
                cand.best_gpu_adapter.as_deref().unwrap_or("compatible GPU"),
                fmt_gib(scored.vram_avail_mb),
                cand.best_gpu_measurement_kind
                    .map(MemoryMeasurementKind::as_str)
                    .unwrap_or("measured"),
                fmt_gib(scored.dram_avail_mb),
            ),
            WorkloadProfile::Build => format!(
                "{} CPU cores, {} free RAM, {} free disk",
                scored.cpu_cores,
                fmt_gib(scored.dram_avail_mb),
                fmt_gib(scored.disk_avail_mb),
            ),
        };
        if pos == 0 {
            cand.decision = WorkloadDecision::Recommend;
            cand.reason_codes
                .insert(0, WorkloadReasonCode::EligibleBestCandidate);
            cand.explanation = format!(
                "recommended (#1): verified fresh host with {resource_detail}{warning_note}"
            );
            recommended_host = Some(cand.host.clone());
        } else {
            cand.decision = WorkloadDecision::Eligible;
            cand.reason_codes
                .insert(0, WorkloadReasonCode::EligibleRunnerUp);
            cand.explanation = format!(
                "eligible (#{rank}): verified fresh host with {resource_detail}{warning_note}"
            );
        }
        match &cand.power {
            Some(p) if p.workload != WorkloadReadiness::Clear => {
                cand.explanation.push_str(&format!(
                    ". Power {}. {}",
                    p.workload.as_str(),
                    p.workload_reason
                ));
            }
            None => cand
                .explanation
                .push_str(". Fresh power guidance unavailable."),
            _ => {}
        }
    }

    for candidate in candidates.iter_mut().filter(|c| c.rank.is_some()) {
        if candidate
            .reason_codes
            .contains(&WorkloadReasonCode::ThermalWarm)
        {
            candidate
                .explanation
                .push_str(" Within 10 °C of a reported thermal limit or above its warning level.");
        }
        if let Some(window) = &candidate.window {
            candidate.explanation.push(' ');
            candidate.explanation.push_str(&window.reason);
        }
    }

    // Stable presentation order: Recommend -> Eligible (by rank) -> Busy -> InsufficientPerDevice
    // -> Unsupported -> Unknown -> Excluded, tie-broken by host asc.
    candidates.sort_by(|a, b| {
        a.decision
            .sort_group()
            .cmp(&b.decision.sort_group())
            .then_with(|| match (a.rank, b.rank) {
                (Some(ra), Some(rb)) => ra.cmp(&rb),
                _ => Ordering::Equal,
            })
            .then_with(|| a.host.cmp(&b.host))
    });

    let fleet_coverage = ObservationCoverage::from_sources(observations);
    let mut summary = match &recommended_host {
        Some(winner) => format!(
            "Recommend `{winner}` for `{}` ({} eligible / {} evaluated; fleet coverage: {})",
            spec.profile,
            eligible_scores.len(),
            candidates.len(),
            fleet_coverage.state.as_str(),
        ),
        None => format!(
            "No eligible host for `{}` (0 eligible / {} evaluated; fleet coverage: {})",
            spec.profile,
            candidates.len(),
            fleet_coverage.state.as_str(),
        ),
    };

    if let Some(secs) = spec.duration_secs {
        summary.push_str(&format!(" · requested runtime {secs}s"));
    }
    WorkloadRecommendationReport {
        target,
        spec,
        read_only: true,
        observed_at_ms: now_ms,
        recommended_host,
        summary,
        fleet_coverage,
        candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AnomalySeverity, BusFamily, CardMode, MemoryEvidence, RawMemoryPoolAtom,
        RawStorageVolumeAtom,
    };

    fn synthetic_card(
        id: &str,
        trust: CardTrust,
        gpu: &str,
        vram_mb: u64,
        health: CardHealth,
    ) -> MachineCard {
        MachineCard {
            id: id.into(),
            address: "192.168.1.50".into(),
            port: 7722,
            os: "Linux".into(),
            distro: "CachyOS".into(),
            arch: "x86_64".into(),
            init: "systemd".into(),
            mode: CardMode::Ro,
            cpu_brand: "AMD Ryzen".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            dram_mb: 32 * 1024,
            gpu: gpu.into(),
            vram_mb,
            storage_gb: 512,
            storage_buses: vec!["nvme".into()],
            caps: vec!["systemd".into()],
            health,
            anomalies: u64::from(health == CardHealth::Attention),
            coverage: CoverageState::Available,
            trust,
            https_url: format!("https://s2.{id}.internal"),
        }
    }

    fn dram_pool(total_gib: u64, free_gib: u64) -> MemoryPool {
        MemoryPool::from_measured(
            RawMemoryPoolAtom {
                id: "dram-system".into(),
                name: "System Physical DRAM".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: total_gib * 1024,
                used_mb: (total_gib - free_gib) * 1024,
                available_mb: free_gib * 1024,
            },
            MemoryEvidence {
                measurement_kind: MemoryMeasurementKind::direct_free,
                measurement_source: "linux:proc_meminfo".into(),
                reported_free_mb: Some(free_gib * 1024),
                reserved_mb: None,
                os_budget_mb: None,
            },
        )
    }

    fn vram_pool(idx: usize, adapter: &str, total_gib: u64, free_gib: u64) -> MemoryPool {
        MemoryPool::from_measured(
            RawMemoryPoolAtom {
                id: format!("vram-gpu-{idx}"),
                name: format!("{adapter} Dedicated VRAM"),
                medium: MemoryMedium::vram,
                adapter: adapter.into(),
                total_mb: total_gib * 1024,
                used_mb: (total_gib - free_gib) * 1024,
                available_mb: free_gib * 1024,
            },
            MemoryEvidence {
                measurement_kind: MemoryMeasurementKind::direct_free,
                measurement_source: "linux:nvidia-smi".into(),
                reported_free_mb: Some(free_gib * 1024),
                reserved_mb: None,
                os_budget_mb: None,
            },
        )
    }

    #[test]
    fn capacity_parser_handles_gib_mib_and_plain_numbers() {
        assert_eq!(parse_capacity_mb("12GiB").unwrap(), 12_288);
        assert_eq!(parse_capacity_mb("16GB").unwrap(), 16_384);
        assert_eq!(parse_capacity_mb("4096MiB").unwrap(), 4_096);
        assert_eq!(parse_capacity_mb("8192").unwrap(), 8_192);
        assert!(parse_capacity_mb("abc").is_err());
    }

    #[test]
    fn unmeasured_gpu_is_neither_busy_nor_proven_free() {
        let mut unknown = vram_pool(1, "unmeasured", 16, 0);
        unknown.available_measured = false;
        unknown.measurement_kind = MemoryMeasurementKind::capacity_only;
        for split in [false, true] {
            let mut spec = WorkloadSpec::for_profile(WorkloadProfile::Inference);
            spec.min_vram_mb = Some(8192);
            spec.allow_multi_gpu_split = split;
            for free in [1, 12] {
                let peer = PeerWorkloadEvidence {
                    card: synthetic_card("gpu", CardTrust::Verified, "gpu", 16384, CardHealth::Ok),
                    observed_at_ms: Some(1000),
                    refreshed: true,
                    power: None,
                    refresh_error: None,
                    memory_pools: Some(vec![
                        dram_pool(32, 24),
                        vram_pool(0, "measured", 16, free),
                        unknown.clone(),
                    ]),
                    storage_volumes: None,
                    anomalies: vec![],
                };
                let mut unmeasured = peer.clone();
                unmeasured.memory_pools = Some(vec![dram_pool(32, 24), unknown.clone()]);
                let mut no_minimum = spec.clone();
                no_minimum.min_vram_mb = None;
                let missing =
                    evaluate_workload_recommendations("this", no_minimum, 1000, vec![unmeasured]);
                assert_eq!(missing.candidates[0].decision, WorkloadDecision::Unknown);
                let report =
                    evaluate_workload_recommendations("this", spec.clone(), 1000, vec![peer]);
                assert_eq!(
                    report.candidates[0].decision,
                    if free == 1 {
                        WorkloadDecision::Unknown
                    } else {
                        WorkloadDecision::Recommend
                    }
                );
            }
        }
    }

    #[test]
    fn six_peer_synthetic_inference_matrix_and_offline_recheck_are_deterministic() {
        let now_ms = 1_750_000_000_000_u64;
        let mut spec = WorkloadSpec::for_profile(WorkloadProfile::Inference);
        spec.min_vram_mb = Some(12 * 1024);
        spec.min_ram_mb = Some(16 * 1024);

        let peer_a = PeerWorkloadEvidence {
            card: synthetic_card(
                "peer-a",
                CardTrust::Verified,
                "RTX 4090",
                24 * 1024,
                CardHealth::Attention,
            ),
            observed_at_ms: Some(now_ms - 5_000),
            refreshed: true,
            power: None,
            refresh_error: None,
            memory_pools: Some(vec![dram_pool(32, 24), vram_pool(0, "RTX 4090", 24, 18)]),
            storage_volumes: None,
            anomalies: vec![AnomalyFinding {
                domain: "audio".into(),
                entity_id: "mic-0".into(),
                code: "AUDIO_DEVICE_MUTED".into(),
                severity: AnomalySeverity::advisory,
                summary: "Unrelated USB microphone muted".into(),
                inspect_cmd: "s2 audio.devices.recording".into(),
            }],
        };
        let peer_b = PeerWorkloadEvidence {
            card: synthetic_card(
                "peer-b",
                CardTrust::Verified,
                "RTX 4090",
                24 * 1024,
                CardHealth::Ok,
            ),
            observed_at_ms: Some(now_ms - 3_000),
            refreshed: true,
            power: None,
            refresh_error: None,
            memory_pools: Some(vec![dram_pool(32, 24), vram_pool(0, "RTX 4090", 24, 6)]),
            storage_volumes: None,
            anomalies: Vec::new(),
        };
        let peer_c = PeerWorkloadEvidence {
            card: synthetic_card(
                "peer-c",
                CardTrust::Verified,
                "Dual RTX 3070",
                16 * 1024,
                CardHealth::Ok,
            ),
            observed_at_ms: Some(now_ms - 2_000),
            refreshed: true,
            power: None,
            refresh_error: None,
            memory_pools: Some(vec![
                dram_pool(32, 24),
                vram_pool(0, "RTX 3070 #0", 8, 8),
                vram_pool(1, "RTX 3070 #1", 8, 8),
            ]),
            storage_volumes: None,
            anomalies: Vec::new(),
        };
        let peer_d = PeerWorkloadEvidence {
            card: synthetic_card("peer-d", CardTrust::Verified, "none", 0, CardHealth::Ok),
            observed_at_ms: Some(now_ms - 1_000),
            refreshed: true,
            power: None,
            refresh_error: None,
            memory_pools: Some(vec![dram_pool(32, 24)]),
            storage_volumes: None,
            anomalies: Vec::new(),
        };
        let peer_e = PeerWorkloadEvidence {
            card: synthetic_card(
                "peer-e",
                CardTrust::Verified,
                "RTX 4090",
                24 * 1024,
                CardHealth::Ok,
            ),
            observed_at_ms: Some(now_ms - 300_000),
            refreshed: false,
            power: None,
            refresh_error: Some((
                FleetFailureKind::Timeout,
                "refresh timed out after 5s".into(),
            )),
            memory_pools: None,
            storage_volumes: None,
            anomalies: Vec::new(),
        };
        let peer_f = PeerWorkloadEvidence {
            card: synthetic_card(
                "peer-f",
                CardTrust::Ambient,
                "RTX 4090",
                24 * 1024,
                CardHealth::Ok,
            ),
            observed_at_ms: Some(now_ms - 1_000),
            refreshed: false,
            power: None,
            refresh_error: None,
            memory_pools: Some(vec![dram_pool(32, 24), vram_pool(0, "RTX 4090", 24, 22)]),
            storage_volumes: None,
            anomalies: Vec::new(),
        };

        let report = evaluate_workload_recommendations(
            "all",
            spec.clone(),
            now_ms,
            vec![
                peer_a,
                peer_b.clone(),
                peer_c.clone(),
                peer_d.clone(),
                peer_e.clone(),
                peer_f.clone(),
            ],
        );
        assert!(report.read_only);
        assert_eq!(report.recommended_host.as_deref(), Some("peer-a"));
        assert_eq!(report.fleet_coverage.state, CoverageState::Partial);

        let by_host = |h: &str| {
            report
                .candidates
                .iter()
                .find(|c| c.host == h)
                .unwrap_or_else(|| panic!("missing candidate {h}"))
        };
        assert_eq!(by_host("peer-a").decision, WorkloadDecision::Recommend);
        assert!(
            by_host("peer-a")
                .reason_codes
                .contains(&WorkloadReasonCode::UnrelatedHealthWarningNoted)
        );
        assert_eq!(by_host("peer-b").decision, WorkloadDecision::Busy);
        assert_eq!(
            by_host("peer-b").reason_codes,
            vec![WorkloadReasonCode::VramCurrentlyBusy]
        );
        assert_eq!(
            by_host("peer-c").decision,
            WorkloadDecision::InsufficientPerDevice
        );
        assert_eq!(
            by_host("peer-c").reason_codes,
            vec![WorkloadReasonCode::InsufficientPerDeviceVram]
        );
        assert_eq!(by_host("peer-d").decision, WorkloadDecision::Unsupported);
        assert_eq!(
            by_host("peer-d").reason_codes,
            vec![WorkloadReasonCode::NoCompatibleAccelerator]
        );
        assert_eq!(by_host("peer-e").decision, WorkloadDecision::Unknown);
        assert_eq!(
            by_host("peer-e").reason_codes,
            vec![WorkloadReasonCode::EvidenceStaleRefreshTimedOut]
        );
        assert_eq!(by_host("peer-f").decision, WorkloadDecision::Excluded);
        assert_eq!(
            by_host("peer-f").reason_codes,
            vec![WorkloadReasonCode::TrustPolicyUnverified]
        );

        // Repeat with Peer A offline -> NO recommendation!
        let peer_a_offline = PeerWorkloadEvidence {
            card: synthetic_card(
                "peer-a",
                CardTrust::Verified,
                "RTX 4090",
                24 * 1024,
                CardHealth::Attention,
            ),
            observed_at_ms: Some(now_ms - 180_000),
            refreshed: false,
            power: None,
            refresh_error: Some((FleetFailureKind::Timeout, "peer-a offline".into())),
            memory_pools: None,
            storage_volumes: None,
            anomalies: Vec::new(),
        };
        let offline_report = evaluate_workload_recommendations(
            "all",
            spec,
            now_ms,
            vec![peer_a_offline, peer_b, peer_c, peer_d, peer_e, peer_f],
        );
        assert_eq!(offline_report.recommended_host, None);
    }

    #[test]
    fn build_and_encoding_profiles_reuse_same_contract_and_tie_break_deterministically() {
        let now_ms = 1_750_000_000_000_u64;
        let build_spec = WorkloadSpec::for_profile(WorkloadProfile::Build);
        let mk_build_peer = |id: &str, cores: u64, free_disk_gib: u64| {
            let mut card = synthetic_card(id, CardTrust::Verified, "none", 0, CardHealth::Ok);
            card.cpu_cores = cores;
            PeerWorkloadEvidence {
                card,
                observed_at_ms: Some(now_ms - 1_000),
                refreshed: true,
                power: None,
                refresh_error: None,
                memory_pools: Some(vec![dram_pool(32, 24)]),
                storage_volumes: Some(vec![StorageVolume::from_atom(RawStorageVolumeAtom {
                    id: "root".into(),
                    mount: "/".into(),
                    label: "root".into(),
                    filesystem: "ext4".into(),
                    bus: BusFamily::nvme,
                    removable: false,
                    readonly: false,
                    total_mb: 500 * 1024,
                    available_mb: free_disk_gib * 1024,
                })]),
                anomalies: Vec::new(),
            }
        };

        let powered = |id: &str, cores, workload, age| {
            let mut peer = mk_build_peer(id, cores, 100);
            peer.power = Some(WorkloadPower {
                workload,
                workload_reason: "fixture".into(),
                supply: None,
                reserve: None,
                continuity: None,
                workload_conditions: None,
                observed_at_ms: now_ms - age,
                cpu_thermal: None,
                cpu_temperature_c: None,
                cpu_headroom_c: None,
                gpu_thermal: None,
                gpu_temperature_c: None,
                gpu_headroom_c: None,
                zone_thermal: None,
                zone_temperature_c: None,
                zone_headroom_c: None,
                battery_count: None,
                battery_health_percent: None,
                battery_watts: None,
                battery_critical: None,
                time_to_full_minutes: None,
                energy_wh: None,
                full_wh: None,
                design_wh: None,
                cycle_count: None,
                battery_percent: None,
                source: Some("external".into()),
                reboot_required: Some(false),
                battery_state: None,
                battery_present: None,
                time_remaining_minutes: None,
                pending_action: None,
                pending_action_at_ms: None,
                schedule_only_hold: None,
            });
            peer
        };
        use WorkloadReadiness::*;
        let held = powered("held", 64, Hold, 0);
        let ranked = evaluate_workload_recommendations(
            "all",
            build_spec.clone(),
            now_ms,
            vec![
                held.clone(),
                powered("check", 16, Review, 0),
                powered("ready", 4, Clear, 0),
                powered("stale", 32, Clear, 90_000),
                powered("uncertain", 8, Unknown, 0),
                mk_build_peer("older", 6, 100),
            ],
        );
        assert_eq!(ranked.recommended_host.as_deref(), Some("ready"));
        assert_eq!(ranked.candidates[1].host, "check");
        assert_eq!(ranked.candidates[2].host, "stale");
        assert!(ranked.candidates[2].power.is_none());
        assert!(
            ranked.candidates[2..5]
                .iter()
                .all(|c| c.reason_codes.contains(&WorkloadReasonCode::PowerUnknown))
        );
        let alone =
            evaluate_workload_recommendations("all", build_spec.clone(), now_ms, vec![held]);
        assert_eq!(alone.recommended_host, None);
        assert_eq!(
            alone.candidates[0].reason_codes,
            [WorkloadReasonCode::PowerHold]
        );
        assert!(alone.candidates[0].dram_available_mb.is_some());

        let mut warm = powered("warm", 24, Clear, 0);
        let p = warm.power.as_mut().unwrap();
        p.cpu_thermal = Some("warm".into());
        p.cpu_temperature_c = Some(94.0);
        p.cpu_headroom_c = Some(6.0);
        let mut cool = powered("cool", 8, Clear, 0);
        let p = cool.power.as_mut().unwrap();
        p.gpu_thermal = Some("throttled".into());
        p.gpu_temperature_c = Some(88.0);
        assert_eq!(
            crate::ThermalPressure::assess(p, true).unwrap().state,
            "throttled"
        );
        let ranked = evaluate_workload_recommendations(
            "all",
            build_spec.clone(),
            now_ms,
            vec![warm.clone(), cool],
        );
        assert_eq!(ranked.recommended_host.as_deref(), Some("cool"));
        for state in ["critical", "throttled"] {
            warm.power.as_mut().unwrap().cpu_thermal = Some(state.into());
            let report = evaluate_workload_recommendations(
                "all",
                build_spec.clone(),
                now_ms,
                vec![warm.clone()],
            );
            assert!(report.recommended_host.is_none());
            assert_eq!(report.candidates[0].decision, WorkloadDecision::Busy);
        }
        let timed = |peer, seconds| {
            let mut spec = build_spec.clone();
            spec.duration_secs = Some(seconds);
            evaluate_workload_recommendations("all", spec, now_ms, vec![peer])
                .candidates
                .remove(0)
        };
        let mut portable = powered("portable", 12, Review, 1_000);
        let p = portable.power.as_mut().unwrap();
        p.source = Some("battery".into());
        p.time_remaining_minutes = Some(120);
        let quick = timed(portable.clone(), 300);
        assert_eq!(quick.decision, WorkloadDecision::Recommend);
        assert_eq!(quick.window.unwrap().battery_remaining_secs, Some(7199));
        for seconds in [7199, 7200, 28800] {
            let long = timed(portable.clone(), seconds);
            assert_eq!(long.reason_codes, [WorkloadReasonCode::RuntimeInsufficient]);
            assert!(long.rank.is_none());
        }
        portable.power.as_mut().unwrap().time_remaining_minutes = None;
        assert_eq!(timed(portable, 5).decision, WorkloadDecision::Unknown);
        assert_eq!(
            timed(powered("stale", 8, Clear, 90_000), 300).decision,
            WorkloadDecision::Unknown
        );
        assert_eq!(
            timed(mk_build_peer("legacy", 4, 100), 300).reason_codes,
            [WorkloadReasonCode::RuntimeUnknown]
        );
        assert_eq!(
            timed(powered("desk", 8, Clear, 0), 28800)
                .window
                .unwrap()
                .status,
            RuntimeStatus::NoKnownLimit
        );

        let mut scheduled = powered("planned", 8, Hold, 0);
        let p = scheduled.power.as_mut().unwrap();
        p.pending_action = Some("restart".into());
        p.pending_action_at_ms = Some(now_ms + 3_600_000);
        p.schedule_only_hold = Some(true);
        assert_eq!(
            timed(scheduled.clone(), 300).power.unwrap().workload,
            Review
        );
        assert_eq!(
            timed(scheduled.clone(), 3600).reason_codes,
            [WorkloadReasonCode::ScheduledInterruption]
        );
        scheduled.power.as_mut().unwrap().schedule_only_hold = Some(false);
        assert_eq!(
            timed(scheduled.clone(), 300).reason_codes,
            [WorkloadReasonCode::PowerHold]
        );
        scheduled.power.as_mut().unwrap().pending_action_at_ms = None;
        assert!(timed(scheduled, 300).rank.is_none());

        // Tie on cores + RAM + disk -> lexicographically earlier host (`build-alpha`) wins!
        let report = evaluate_workload_recommendations(
            "all",
            build_spec,
            now_ms,
            vec![
                mk_build_peer("build-zeta", 8, 100),
                mk_build_peer("build-alpha", 8, 100),
                mk_build_peer("build-small", 2, 100),
            ],
        );
        assert_eq!(report.recommended_host.as_deref(), Some("build-alpha"));
        assert_eq!(report.candidates[0].decision, WorkloadDecision::Recommend);
        assert_eq!(report.candidates[1].host, "build-zeta");
        assert_eq!(report.candidates[1].decision, WorkloadDecision::Eligible);
        assert_eq!(report.candidates[2].host, "build-small");
        assert_eq!(
            report.candidates[2].decision,
            WorkloadDecision::InsufficientPerDevice
        );
    }
}
