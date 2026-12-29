use crate::{CoverageState, ObservationCoverage};
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
/// Caller OS token privilege / integrity level.
#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ElevationLevel {
    standard,
    elevated,
    system,
}

impl ElevationLevel {
    pub fn is_privileged(self) -> bool {
        matches!(self, Self::elevated | Self::system)
    }
}

/// Cold, zero-I/O adapter identity and active host capability facets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub adapter_id: String,
    pub os_family: String,
    pub arch: String,
    pub caller_user: String,
    pub elevation: ElevationLevel,
    pub capabilities: Vec<String>,
}

// ============================================================================
// 8. HOST ROLLUP (`this`) & DOCTOR ANOMALIES (`doctor`)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnomalySeverity {
    advisory,
    warning,
    critical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnomalyFinding {
    pub code: String,
    pub severity: AnomalySeverity,
    pub domain: String,
    pub entity_id: String,
    pub summary: String,
    pub inspect_cmd: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub hostname: String,
    pub health: CardHealth,
    pub coverage: ObservationCoverage,
    pub total_checks_evaluated: usize,
    pub anomaly_count: usize,
    pub findings: Vec<AnomalyFinding>,
}

impl DoctorReport {
    /// Returns `true` only when all required domains completed cleanly with zero findings.
    pub const fn is_healthy(&self) -> bool {
        matches!(self.health, CardHealth::Ok)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThisRollup {
    pub target: String,
    pub hostname: String,
    pub os_family: String,
    pub os_version: String,
    pub kernel_build: String,
    pub arch: String,
    pub cpu_brand: String,
    pub physical_cores: u32,
    pub logical_cpus: u32,
    pub cpu_usage_ratio: f64,
    pub uptime_secs: u64,
    pub caller_user: String,
    pub elevation: ElevationLevel,
    pub capabilities: Vec<String>,
    pub dram_total_mb: u64,
    pub dram_available_mb: u64,
    pub dram_usage_ratio: f64,
    pub gpu_count: usize,
    pub gpu_primary: Option<String>,
    pub vram_total_mb: u64,
    pub vram_available_mb: u64,
    pub storage_volumes: usize,
    pub storage_total_gb: f64,
    pub storage_available_gb: f64,
    pub services_up: usize,
    pub services_total: usize,
    pub processes_total: usize,
    pub listening_sockets: usize,
    pub wildcard_sockets: usize,
    pub health: CardHealth,
    pub coverage: ObservationCoverage,
    pub anomaly_count: usize,
    pub top_anomalies: Vec<AnomalyFinding>,
}

// ============================================================================
// 9. MACHINE CARD (`card` / Gear-1 mDNS `lan cards`)
// ============================================================================

/// Access posture advertised by a host's `MachineCard`.
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CardMode {
    Local,
    Ro,
    Rw,
}

impl CardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ro => "ro",
            Self::Rw => "rw",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local" => Some(Self::Local),
            "ro" => Some(Self::Ro),
            "rw" => Some(Self::Rw),
            _ => None,
        }
    }
}

/// Canonical 3-state health verdict shared by `doctor`, `this`, and `card`.
///
/// - `Ok`: All required observations completed cleanly with zero findings.
/// - `Attention`: One or more anomaly findings are present (preserving any coverage gaps too).
/// - `Indeterminate`: Zero findings were observed, but at least one required observation failed,
///   expired, lacked permission, or was never collected.
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CardHealth {
    Ok,
    Attention,
    Indeterminate,
}

impl CardHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Attention => "attention",
            Self::Indeterminate => "indeterminate",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ok" | "healthy" => Some(Self::Ok),
            "attention" => Some(Self::Attention),
            "indeterminate" | "unknown" => Some(Self::Indeterminate),
            _ => None,
        }
    }

    /// Single canonical verdict rule shared across `doctor`, `this`, and `card`.
    pub const fn from_audit(findings_count: usize, coverage: &ObservationCoverage) -> Self {
        if findings_count > 0 {
            Self::Attention
        } else if coverage.is_complete() {
            Self::Ok
        } else {
            Self::Indeterminate
        }
    }
}

/// Cryptographic or local trust provenance of a [`MachineCard`].
#[derive(Queryable, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CardTrust {
    Verified,
    #[default]
    Ambient,
    Local,
}

impl CardTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Ambient => "ambient",
            Self::Local => "local",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "verified" => Some(Self::Verified),
            "ambient" => Some(Self::Ambient),
            "local" => Some(Self::Local),
            _ => None,
        }
    }
}

/// Compact, mDNS-TXT-sized hardware, OS, capability, and health identity card for local or LAN peer hosts.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineCard {
    pub id: String,
    pub address: String,
    pub port: u64,
    pub os: String,
    pub distro: String,
    pub arch: String,
    pub init: String,
    pub mode: CardMode,
    pub cpu_brand: String,
    pub cpu_cores: u64,
    pub cpu_threads: u64,
    pub dram_mb: u64,
    pub gpu: String,
    pub vram_mb: u64,
    pub storage_gb: u64,
    #[serde(with = "card_tags")]
    pub storage_buses: Vec<String>,
    #[serde(with = "card_tags")]
    pub caps: Vec<String>,
    pub health: CardHealth,
    pub anomalies: u64,
    #[serde(default)]
    pub coverage: CoverageState,
    #[serde(default)]
    pub trust: CardTrust,
    #[serde(default)]
    pub https_url: String,
}

// LinqR operates on elements. The v1 card and DNS-SD formats carry CSV tokens.
mod card_tags {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn parse(csv: &str) -> Vec<String> {
        csv.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    pub fn serialize<S: Serializer>(tags: &[String], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&tags.join(","))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Tags {
            Csv(String),
            List(Vec<String>),
        }
        Ok(match Tags::deserialize(de)? {
            Tags::Csv(csv) => parse(&csv),
            Tags::List(list) => list,
        })
    }
}

fn truncate_clean(input: &str, max_chars: usize) -> String {
    let trimmed = input.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    trimmed
        .chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Truncates a comma-separated list cleanly on item boundaries so mDNS TXT entries
/// never slice a capability token in half (e.g. `system.clock,syste`).
fn truncate_csv_clean(input: &[String], max_bytes: usize) -> String {
    let mut out = String::new();
    for raw in input {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        let needed = if out.is_empty() {
            item.len()
        } else {
            out.len() + 1 + item.len()
        };
        if needed > max_bytes {
            break;
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(item);
    }
    out
}

impl MachineCard {
    /// Encodes the card into compact DNS-SD TXT `(key, value)` pairs (~220–360 bytes total)
    /// suitable for single-UDP mDNS multicast announcements.
    pub fn to_mdns_txt(&self) -> Vec<(String, String)> {
        vec![
            ("v".to_owned(), "1".to_owned()),
            ("os".to_owned(), truncate_clean(&self.os, 16)),
            ("distro".to_owned(), truncate_clean(&self.distro, 48)),
            ("arch".to_owned(), truncate_clean(&self.arch, 16)),
            ("init".to_owned(), truncate_clean(&self.init, 16)),
            ("mode".to_owned(), self.mode.as_str().to_owned()),
            ("cpu".to_owned(), truncate_clean(&self.cpu_brand, 48)),
            (
                "cores".to_owned(),
                format!("{}/{}", self.cpu_cores, self.cpu_threads),
            ),
            ("dram".to_owned(), self.dram_mb.to_string()),
            ("gpu".to_owned(), truncate_clean(&self.gpu, 48)),
            ("vram".to_owned(), self.vram_mb.to_string()),
            ("stor".to_owned(), self.storage_gb.to_string()),
            (
                "buses".to_owned(),
                truncate_csv_clean(&self.storage_buses, 48),
            ),
            ("caps".to_owned(), truncate_csv_clean(&self.caps, 128)),
            ("health".to_owned(), self.health.as_str().to_owned()),
            ("anom".to_owned(), self.anomalies.to_string()),
            ("cov".to_owned(), self.coverage.as_str().to_owned()),
        ]
    }

    /// Reconstructs a [`MachineCard`] from discovered DNS-SD TXT `(key, value)` pairs.
    pub fn from_mdns_txt(
        id: &str,
        address: &str,
        port: u64,
        txt: &[(String, String)],
    ) -> Option<Self> {
        let map: BTreeMap<&str, &str> = txt.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

        let os = map.get("os").copied()?.trim();
        let arch = map.get("arch").copied()?.trim();
        if id.trim().is_empty() || os.is_empty() || arch.is_empty() {
            return None;
        }

        let (cpu_cores, cpu_threads) = if let Some(cores_val) = map.get("cores") {
            let (c, t) = cores_val.split_once('/')?;
            (c.trim().parse::<u64>().ok()?, t.trim().parse::<u64>().ok()?)
        } else {
            (0, 0)
        };

        let mode = map
            .get("mode")
            .and_then(|v| CardMode::parse(v))
            .unwrap_or(CardMode::Ro);

        let dram_mb = map
            .get("dram")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let vram = map.get("vram").and_then(|v| v.trim().parse::<u64>().ok());
        let gpu = map.get("gpu").map(|v| v.trim()).filter(|v| !v.is_empty());
        let storage_gb = map
            .get("stor")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let anomalies = map
            .get("anom")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let coverage = map
            .get("cov")
            .and_then(|v| CoverageState::parse(v))
            .unwrap_or(CoverageState::Unavailable);
        let coverage = if coverage.is_complete() && (gpu.is_none() || vram.is_none()) {
            CoverageState::Partial
        } else {
            coverage
        };
        let health = map
            .get("health")
            .and_then(|v| CardHealth::parse(v))
            .unwrap_or(if anomalies > 0 {
                CardHealth::Attention
            } else {
                CardHealth::Indeterminate
            });

        Some(Self {
            id: id.trim().to_owned(),
            address: address.trim().to_owned(),
            port,
            os: os.to_owned(),
            distro: map.get("distro").copied().unwrap_or(os).trim().to_owned(),
            arch: arch.to_owned(),
            init: map
                .get("init")
                .copied()
                .unwrap_or("unknown")
                .trim()
                .to_owned(),
            mode,
            cpu_brand: map
                .get("cpu")
                .copied()
                .unwrap_or("unknown")
                .trim()
                .to_owned(),
            cpu_cores,
            cpu_threads,
            dram_mb,
            gpu: gpu.unwrap_or("unknown").to_owned(),
            vram_mb: vram.unwrap_or_default(),
            storage_gb,
            storage_buses: card_tags::parse(map.get("buses").copied().unwrap_or("")),
            caps: card_tags::parse(map.get("caps").copied().unwrap_or("")),
            health,
            anomalies,
            coverage,
            trust: CardTrust::Ambient,
            https_url: String::new(),
        })
    }
}

// ============================================================================
// 10. HOST SNAPSHOT & DIFF (`snapshot` / `diff`)
// ============================================================================

/// Single service status transition detected between baseline and live host state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceDelta {
    pub id: String,
    pub before: String,
    pub after: String,
}

/// Stable identity and measurement method for one snapshot memory pool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMemorySource {
    pub medium: crate::MemoryMedium,
    pub kind: crate::MemoryMeasurementKind,
    pub source: String,
    pub capacity_mb: u64,
}

/// Point-in-time host baseline snapshot for drift comparison via `s2 diff <path>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSnapshot {
    pub timestamp_ms: u64,
    pub hostname: String,
    /// Baselines lacking source identity cannot prove comparability.
    pub coverage: crate::ObservationCoverage,
    pub memory_sources: BTreeMap<String, SnapshotMemorySource>,
    pub dram_used_mb: u64,
    pub vram_used_mb: u64,
    pub sockets: Vec<String>,
    pub services: BTreeMap<String, String>,
    pub process_names: BTreeMap<u64, String>,
    pub anomaly_keys: Vec<String>,
}

/// Structured state drift between a saved [`HostSnapshot`] baseline and current live host state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDiff {
    pub baseline_hostname: String,
    pub baseline_timestamp_ms: u64,
    pub current_timestamp_ms: u64,
    pub dram_delta_mb: i64,
    pub vram_delta_mb: i64,
    pub sockets_added: Vec<String>,
    pub sockets_removed: Vec<String>,
    pub services_changed: Vec<ServiceDelta>,
    pub processes_added: Vec<String>,
    pub processes_removed: Vec<String>,
    pub anomalies_added: Vec<String>,
    pub anomalies_removed: Vec<String>,
    pub clean: bool,
}

impl HostDiff {
    /// Computes a deterministic drift report from `baseline` to `current`.
    pub fn between(
        baseline: &HostSnapshot,
        current: &HostSnapshot,
    ) -> Result<Self, crate::S2Error> {
        fn sources(snapshot: &HostSnapshot) -> Option<BTreeMap<&str, &str>> {
            let coverage = &snapshot.coverage;
            if !coverage.is_complete()
                || coverage.observed_at_ms == 0
                || !snapshot.memory_sources.values().all(|pool| {
                    pool.kind != crate::MemoryMeasurementKind::capacity_only && pool.capacity_mb > 0
                })
                || &crate::ObservationCoverage::from_sources(coverage.sources.clone()) != coverage
            {
                return None;
            }
            let mut ids = BTreeMap::new();
            for s in &coverage.sources {
                if s.domain.is_empty()
                    || s.source.is_empty()
                    || s.observed_at_ms == 0
                    || ids.insert(s.domain.as_str(), s.source.as_str()).is_some()
                {
                    return None;
                }
            }
            Some(ids)
        }
        let invalid = || {
            crate::S2Error::Adapter("Snapshots need complete evidence from the same host, sources and memory pools. Capture a new baseline.".into())
        };
        if baseline.hostname.is_empty()
            || baseline.hostname != current.hostname
            || sources(baseline).ok_or_else(invalid)? != sources(current).ok_or_else(invalid)?
            || baseline.memory_sources != current.memory_sources
        {
            return Err(invalid());
        }
        let delta = |now: u64, then: u64| {
            i64::try_from(i128::from(now) - i128::from(then)).map_err(|_| invalid())
        };
        let dram_delta_mb = delta(current.dram_used_mb, baseline.dram_used_mb)?;
        let vram_delta_mb = delta(current.vram_used_mb, baseline.vram_used_mb)?;

        let base_socks: BTreeSet<&str> = baseline.sockets.iter().map(String::as_str).collect();
        let cur_socks: BTreeSet<&str> = current.sockets.iter().map(String::as_str).collect();
        let sockets_added: Vec<String> = cur_socks
            .difference(&base_socks)
            .map(|s| (*s).to_owned())
            .collect();
        let sockets_removed: Vec<String> = base_socks
            .difference(&cur_socks)
            .map(|s| (*s).to_owned())
            .collect();

        let all_svcs: BTreeSet<&str> = baseline
            .services
            .keys()
            .chain(current.services.keys())
            .map(String::as_str)
            .collect();
        let mut services_changed = Vec::new();
        for svc_id in all_svcs {
            let before = baseline.services.get(svc_id).map(String::as_str);
            let after = current.services.get(svc_id).map(String::as_str);
            if before != after {
                services_changed.push(ServiceDelta {
                    id: svc_id.to_owned(),
                    before: before.unwrap_or("absent").to_owned(),
                    after: after.unwrap_or("absent").to_owned(),
                });
            }
        }

        let processes_added: Vec<String> = current
            .process_names
            .iter()
            .filter(|(pid, name)| baseline.process_names.get(*pid) != Some(*name))
            .map(|(pid, name)| format!("{name} (pid {pid})"))
            .collect();
        let processes_removed: Vec<String> = baseline
            .process_names
            .iter()
            .filter(|(pid, name)| current.process_names.get(*pid) != Some(*name))
            .map(|(pid, name)| format!("{name} (pid {pid})"))
            .collect();

        let base_anoms: BTreeSet<&str> = baseline.anomaly_keys.iter().map(String::as_str).collect();
        let cur_anoms: BTreeSet<&str> = current.anomaly_keys.iter().map(String::as_str).collect();
        let anomalies_added: Vec<String> = cur_anoms
            .difference(&base_anoms)
            .map(|s| (*s).to_owned())
            .collect();
        let anomalies_removed: Vec<String> = base_anoms
            .difference(&cur_anoms)
            .map(|s| (*s).to_owned())
            .collect();

        let clean = sockets_added.is_empty()
            && sockets_removed.is_empty()
            && services_changed.is_empty()
            && processes_added.is_empty()
            && processes_removed.is_empty()
            && anomalies_added.is_empty()
            && anomalies_removed.is_empty();

        Ok(Self {
            baseline_hostname: baseline.hostname.clone(),
            baseline_timestamp_ms: baseline.timestamp_ms,
            current_timestamp_ms: current.timestamp_ms,
            dram_delta_mb,
            vram_delta_mb,
            sockets_added,
            sockets_removed,
            services_changed,
            processes_added,
            processes_removed,
            anomalies_added,
            anomalies_removed,
            clean,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostFacts {
    pub hostname: String,
    pub os_family: String,
    pub os_version: String,
    pub kernel_build: String,
    pub arch: String,
    pub cpu_brand: String,
    pub physical_cores: u32,
    pub logical_cpus: u32,
    pub cpu_usage_ratio: f64,
    pub uptime_secs: u64,
}
