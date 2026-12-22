use linqr::prelude::*;
use serde::{Deserialize, Serialize};

/// Truthful observation coverage state for a single domain source or a composite S² report.
///
/// Maps directly onto Koi's `Answer<T>` / `Coverage` vocabulary without introducing crate coupling:
/// - [`CoverageState::Available`]   -> Koi `Coverage::Available` (all required sources observed cleanly)
/// - [`CoverageState::Stale`]       -> Koi `Coverage::Stale` (observations exist but exceeded freshness window)
/// - [`CoverageState::Partial`]     -> Koi `Coverage::Unavailable` (some required sources succeeded, others failed/denied)
/// - [`CoverageState::Unavailable`] -> Koi `Coverage::Unavailable` (no required source could be observed)
#[derive(Queryable, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CoverageState {
    #[default]
    Available,
    Partial,
    Stale,
    Unavailable,
}

impl CoverageState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Partial => "partial",
            Self::Stale => "stale",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "available" | "complete" | "full" => Some(Self::Available),
            "partial" | "degraded" => Some(Self::Partial),
            "stale" | "expired" => Some(Self::Stale),
            "unavailable" | "failed" | "missing" => Some(Self::Unavailable),
            _ => None,
        }
    }

    /// Returns `true` only when every required source was observed fresh and cleanly.
    pub const fn is_complete(self) -> bool {
        matches!(self, Self::Available)
    }

    /// Documents the canonical Koi `koi-wire::Coverage` state corresponding to this S² coverage.
    pub const fn koi_coverage_state(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Stale => "stale",
            Self::Partial | Self::Unavailable => "unavailable",
        }
    }
}

/// Provenance and freshness record for a single required observation domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceObservation {
    /// Required domain identifier (e.g. `"memory"`, `"storage"`, `"devices"`, `"sockets"`, `"services"`).
    pub domain: String,
    /// Native adapter or rule-engine provenance that produced (or attempted) this observation.
    pub source: String,
    /// Observation state (`available` | `stale` | `unavailable`).
    pub state: CoverageState,
    /// Number of entity checks actually completed in this domain (`0` when `unavailable`).
    pub checks_evaluated: usize,
    /// Unix epoch milliseconds when the underlying source was observed (distinct from render time).
    pub observed_at_ms: u64,
    /// Optional monotonic source revision when provided by the backing collector or Koi.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// Explicit reason whenever `state != CoverageState::Available`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl SourceObservation {
    /// Constructs a completed, fresh observation for a single domain.
    pub fn available(
        domain: impl Into<String>,
        source: impl Into<String>,
        checks_evaluated: usize,
        observed_at_ms: u64,
        revision: Option<u64>,
    ) -> Self {
        Self {
            domain: domain.into(),
            source: source.into(),
            state: CoverageState::Available,
            checks_evaluated,
            observed_at_ms,
            revision,
            reason: None,
        }
    }

    /// Constructs a stale/expired observation that still produced usable entity checks.
    pub fn stale(
        domain: impl Into<String>,
        source: impl Into<String>,
        checks_evaluated: usize,
        observed_at_ms: u64,
        revision: Option<u64>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            domain: domain.into(),
            source: source.into(),
            state: CoverageState::Stale,
            checks_evaluated,
            observed_at_ms,
            revision,
            reason: Some(reason.into()),
        }
    }

    /// Constructs a failed, denied, or missing domain observation (`checks_evaluated` is always `0`).
    pub fn unavailable(
        domain: impl Into<String>,
        source: impl Into<String>,
        observed_at_ms: u64,
        revision: Option<u64>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            domain: domain.into(),
            source: source.into(),
            state: CoverageState::Unavailable,
            checks_evaluated: 0,
            observed_at_ms,
            revision,
            reason: Some(reason.into()),
        }
    }
}

/// Aggregated observation coverage across all required domains of a host report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationCoverage {
    /// Rolled-up coverage state across all `sources`.
    pub state: CoverageState,
    /// Earliest non-zero observation timestamp across participating sources (freshness floor).
    pub observed_at_ms: u64,
    /// Number of required domains whose observation and audit completed cleanly (`state == available`).
    pub completed_domains: usize,
    /// Number of required domains that failed, expired, or lacked permission (`state != available`).
    pub degraded_domains: usize,
    /// Per-domain provenance, freshness, and failure reasons.
    pub sources: Vec<SourceObservation>,
}

impl Default for ObservationCoverage {
    fn default() -> Self {
        Self {
            state: CoverageState::Unavailable,
            observed_at_ms: 0,
            completed_domains: 0,
            degraded_domains: 0,
            sources: Vec::new(),
        }
    }
}

impl ObservationCoverage {
    /// Aggregates per-domain [`SourceObservation`]s using one deterministic coverage rule:
    /// - Empty sources -> `Unavailable` (nothing was observed)
    /// - All `Available` -> `Available`
    /// - All `Unavailable` -> `Unavailable`
    /// - Mix containing any `Unavailable` (or `Partial`) -> `Partial`
    /// - Otherwise (at least one `Stale`, zero `Unavailable`) -> `Stale`
    pub fn from_sources(sources: Vec<SourceObservation>) -> Self {
        if sources.is_empty() {
            return Self::default();
        }

        let mut available_count = 0usize;
        let mut stale_count = 0usize;
        let mut unavailable_count = 0usize;
        let mut min_observed_ms: Option<u64> = None;

        for obs in &sources {
            if obs.observed_at_ms > 0 {
                min_observed_ms = Some(match min_observed_ms {
                    Some(prev) => prev.min(obs.observed_at_ms),
                    None => obs.observed_at_ms,
                });
            }
            match obs.state {
                CoverageState::Available => available_count += 1,
                CoverageState::Stale => stale_count += 1,
                CoverageState::Partial | CoverageState::Unavailable => unavailable_count += 1,
            }
        }

        let state = if unavailable_count == sources.len() {
            CoverageState::Unavailable
        } else if unavailable_count > 0 {
            CoverageState::Partial
        } else if stale_count > 0 {
            CoverageState::Stale
        } else {
            CoverageState::Available
        };

        Self {
            state,
            observed_at_ms: min_observed_ms.unwrap_or(0),
            completed_domains: available_count,
            degraded_domains: sources.len() - available_count,
            sources,
        }
    }

    /// Returns `true` only when at least one required domain completed and zero domains are degraded.
    pub const fn is_complete(&self) -> bool {
        self.completed_domains > 0
            && self.degraded_domains == 0
            && matches!(self.state, CoverageState::Available)
    }

    /// Iterates over every degraded (`state != available`) source observation.
    pub fn gaps(&self) -> impl Iterator<Item = &SourceObservation> {
        self.sources
            .iter()
            .filter(|obs| obs.state != CoverageState::Available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_coverage_aggregates_all_states_and_freshness_floor() {
        let empty = ObservationCoverage::from_sources(Vec::new());
        assert_eq!(empty.state, CoverageState::Unavailable);
        assert!(!empty.is_complete());

        let full = ObservationCoverage::from_sources(vec![
            SourceObservation::available("memory", "test/adapter", 2, 1_700_000_050_000, Some(7)),
            SourceObservation::available("storage", "test/adapter", 3, 1_700_000_010_000, Some(7)),
        ]);
        assert_eq!(full.state, CoverageState::Available);
        assert!(full.is_complete());
        assert_eq!(full.completed_domains, 2);
        assert_eq!(full.degraded_domains, 0);
        assert_eq!(full.observed_at_ms, 1_700_000_010_000);
        assert_eq!(full.gaps().count(), 0);

        let partial = ObservationCoverage::from_sources(vec![
            SourceObservation::available("memory", "test/adapter", 2, 1_700_000_050_000, None),
            SourceObservation::unavailable(
                "services",
                "test/adapter",
                1_700_000_060_000,
                None,
                "permission denied",
            ),
        ]);
        assert_eq!(partial.state, CoverageState::Partial);
        assert!(!partial.is_complete());
        assert_eq!(partial.completed_domains, 1);
        assert_eq!(partial.degraded_domains, 1);
        assert_eq!(partial.gaps().count(), 1);
        assert_eq!(partial.state.koi_coverage_state(), "unavailable");

        let stale = ObservationCoverage::from_sources(vec![
            SourceObservation::available("memory", "test/adapter", 2, 1_700_000_050_000, None),
            SourceObservation::stale(
                "devices",
                "test/adapter",
                4,
                1_699_999_000_000,
                None,
                "cached snapshot expired",
            ),
        ]);
        assert_eq!(stale.state, CoverageState::Stale);
        assert!(!stale.is_complete());
        assert_eq!(stale.observed_at_ms, 1_699_999_000_000);
        assert_eq!(stale.state.koi_coverage_state(), "stale");

        let all_down = ObservationCoverage::from_sources(vec![SourceObservation::unavailable(
            "memory",
            "test/adapter",
            1_700_000_050_000,
            None,
            "collector error",
        )]);
        assert_eq!(all_down.state, CoverageState::Unavailable);
        assert!(!all_down.is_complete());
    }
}
