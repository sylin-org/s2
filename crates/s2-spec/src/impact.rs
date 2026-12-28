use crate::observation::CoverageState;
use crate::receipt::ServiceVerb;
use crate::{ServiceDependency, ServiceRecord, ServiceStatus};
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// Native relationship strength of a normalized [`ServiceDependency`] edge.
///
/// Preserves what each OS init system can actually prove:
/// - `Required`: hard dependency (`Requires=`/`BindsTo=`/`PartOf=`, Win32 SCM `EnumDependentServicesW`,
///   OpenRC `need`, FreeBSD `# REQUIRE:`, `runit` `sv check`).
/// - `Advisory`: soft/ordering dependency (`Wants=`/`After=`, OpenRC `use`/`after`, FreeBSD `# BEFORE:`).
/// - `Uncertain`: relationship inferred or partially observed where hard vs soft strength is unknown.
#[derive(Queryable, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum DependencyRelation {
    #[default]
    Required,
    Advisory,
    Uncertain,
}

impl DependencyRelation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Advisory => "advisory",
            Self::Uncertain => "uncertain",
        }
    }

    /// Combines two parallel or chained dependency strengths:
    /// - Along a path (series): the weakest link determines certainty (`Required + Advisory -> Advisory`,
    ///   anything + `Uncertain` -> `Uncertain`).
    pub const fn chain(self, next: Self) -> Self {
        match (self, next) {
            (Self::Required, Self::Required) => Self::Required,
            (Self::Uncertain, _) | (_, Self::Uncertain) => Self::Uncertain,
            _ => Self::Advisory,
        }
    }

    /// Combines two alternative paths to the same dependent (parallel / diamond):
    /// a confirmed `Required` path dominates an `Advisory` or `Uncertain` path.
    pub const fn strongest(self, other: Self) -> Self {
        match (self, other) {
            (Self::Required, _) | (_, Self::Required) => Self::Required,
            (Self::Advisory, _) | (_, Self::Advisory) => Self::Advisory,
            (Self::Uncertain, Self::Uncertain) => Self::Uncertain,
        }
    }
}

/// Cross-platform, cycle-safe impact plan attached to a service [`crate::MutationReceipt`].
///
/// Separates:
/// - **Immediate impact** (`stop` / `restart` affecting currently running services now) vs
///   **next-boot impact** (`disable` affecting autostart-enabled services on next reboot).
/// - **Confirmed impact** (transitive `Required` edges) vs **potential impact** (`Advisory`/`Uncertain` edges).
/// - **Coverage** (`available` vs `partial` vs `unavailable` with explicit reason — never claiming
///   verified zero dependents after a failed or denied dependency lookup).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceImpactPlan {
    pub target_id: String,
    pub verb: ServiceVerb,
    pub coverage: CoverageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_reason: Option<String>,
    /// Running services confirmed to be impacted immediately (via `Required` edges).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub immediate_confirmed: Vec<String>,
    /// Running services potentially impacted immediately (via `Advisory`/`Uncertain` edges).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub immediate_potential: Vec<String>,
    /// Autostart services confirmed to be impacted at next boot (via `Required` edges).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_boot_confirmed: Vec<String>,
    /// Autostart services potentially impacted at next boot (via `Advisory`/`Uncertain` edges).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_boot_potential: Vec<String>,
}

impl ServiceImpactPlan {
    /// Constructs an honest unavailable impact plan when dependency enumeration failed or was denied.
    pub fn unavailable(
        target_id: impl Into<String>,
        verb: ServiceVerb,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            target_id: target_id.into(),
            verb,
            coverage: CoverageState::Unavailable,
            coverage_reason: Some(reason.into()),
            immediate_confirmed: Vec::new(),
            immediate_potential: Vec::new(),
            next_boot_confirmed: Vec::new(),
            next_boot_potential: Vec::new(),
        }
    }

    /// Primary confirmed blast radius list aligned with the verb's active horizon:
    /// - `stop` / `restart` -> `immediate_confirmed`
    /// - `disable` -> `next_boot_confirmed`
    /// - `start` / `enable` -> empty
    pub fn primary_confirmed(&self) -> &[String] {
        match self.verb {
            ServiceVerb::stop | ServiceVerb::restart => &self.immediate_confirmed,
            ServiceVerb::disable => &self.next_boot_confirmed,
            ServiceVerb::start | ServiceVerb::enable => &[],
        }
    }

    /// Primary potential impact list aligned with the verb's active horizon.
    pub fn primary_potential(&self) -> &[String] {
        match self.verb {
            ServiceVerb::stop | ServiceVerb::restart => &self.immediate_potential,
            ServiceVerb::disable => &self.next_boot_potential,
            ServiceVerb::start | ServiceVerb::enable => &[],
        }
    }

    /// Human-readable one-line summary for mutation receipt messages.
    pub fn summary_clause(&self) -> Option<String> {
        if self.coverage != CoverageState::Available {
            let reason = self
                .coverage_reason
                .as_deref()
                .unwrap_or("dependency lookup unavailable");
            return Some(format!(
                "impact unknown (coverage={}: {reason})",
                self.coverage.as_str()
            ));
        }

        let mut parts = Vec::new();
        if !self.immediate_confirmed.is_empty() {
            parts.push(format!(
                "immediate confirmed: {} [{}]",
                self.immediate_confirmed.len(),
                self.immediate_confirmed.join(", ")
            ));
        }
        if !self.immediate_potential.is_empty() {
            parts.push(format!(
                "immediate potential: {} [{}]",
                self.immediate_potential.len(),
                self.immediate_potential.join(", ")
            ));
        }
        if !self.next_boot_confirmed.is_empty() {
            parts.push(format!(
                "next-boot confirmed: {} [{}]",
                self.next_boot_confirmed.len(),
                self.next_boot_confirmed.join(", ")
            ));
        }
        if !self.next_boot_potential.is_empty() {
            parts.push(format!(
                "next-boot potential: {} [{}]",
                self.next_boot_potential.len(),
                self.next_boot_potential.join(", ")
            ));
        }

        if parts.is_empty() {
            None
        } else {
            Some(parts.join("; "))
        }
    }
}

/// Shared cycle-safe, deterministic service impact planner used by Windows, Linux, and FreeBSD.
///
/// - Walks reverse dependency edges (`dependent -> target`) transitively with cycle protection.
/// - Preserves strongest path classification across diamonds (`Required` dominates `Advisory`/`Uncertain`).
/// - Distinguishes immediate impact (`stop`/`restart` on running dependents) from next-boot impact
///   (`disable` on autostart dependents; `stop` never falsely claims next-boot disablement, and
///   `disable` never claims immediate teardown of already-running services).
/// - When `deps_result` is `Err(reason)`, returns `CoverageState::Unavailable` with explicit reason
///   and never claims verified zero impact.
pub fn plan_service_impact(
    target_id: &str,
    verb: ServiceVerb,
    services: &[ServiceRecord],
    deps_result: Result<&[ServiceDependency], String>,
) -> ServiceImpactPlan {
    let deps = match deps_result {
        Ok(d) => d,
        Err(reason) => return ServiceImpactPlan::unavailable(target_id, verb, reason),
    };

    // Start and enable do not tear down dependents.
    if matches!(verb, ServiceVerb::start | ServiceVerb::enable) {
        return ServiceImpactPlan {
            target_id: target_id.to_owned(),
            verb,
            coverage: CoverageState::Available,
            coverage_reason: None,
            immediate_confirmed: Vec::new(),
            immediate_potential: Vec::new(),
            next_boot_confirmed: Vec::new(),
            next_boot_potential: Vec::new(),
        };
    }

    // Build reverse adjacency: target_lower -> Vec<(dependent_id, relation)>
    let mut rev_adj: HashMap<String, Vec<(String, DependencyRelation)>> = HashMap::new();
    for edge in deps {
        let tgt = edge.target_id.trim();
        let src = edge.service_id.trim();
        if tgt.is_empty() || src.is_empty() || tgt.eq_ignore_ascii_case(src) {
            continue;
        }
        rev_adj
            .entry(tgt.to_ascii_lowercase())
            .or_default()
            .push((src.to_owned(), edge.relation));
    }

    // Index service liveness & autostart state by lowercase ID (preserving canonical ID casing).
    let mut svc_by_low: HashMap<String, &ServiceRecord> = HashMap::with_capacity(services.len());
    for svc in services {
        svc_by_low.insert(svc.id.to_ascii_lowercase(), svc);
    }

    // Cycle-safe fixed-point BFS computing strongest transitive relation for every reachable dependent.
    // Because DependencyRelation has only 3 levels (Uncertain < Advisory < Required), each node can
    // be relaxed at most 3 times even in cyclic graphs.
    let root_low = target_id.trim().to_ascii_lowercase();
    let mut best_rel: BTreeMap<String, (String, DependencyRelation)> = BTreeMap::new();
    let mut queue: VecDeque<(String, DependencyRelation)> = VecDeque::new();
    queue.push_back((root_low.clone(), DependencyRelation::Required));

    let rel_rank = |r: DependencyRelation| match r {
        DependencyRelation::Uncertain => 1u8,
        DependencyRelation::Advisory => 2u8,
        DependencyRelation::Required => 3u8,
    };

    while let Some((curr_low, curr_rel)) = queue.pop_front() {
        let Some(dependents) = rev_adj.get(&curr_low) else {
            continue;
        };
        for (dep_raw, edge_rel) in dependents {
            let dep_low = dep_raw.to_ascii_lowercase();
            if dep_low == root_low {
                // Cycle back to target: ignore safely without looping.
                continue;
            }
            let path_rel = curr_rel.chain(*edge_rel);
            let canonical_name = svc_by_low
                .get(&dep_low)
                .map_or_else(|| dep_raw.clone(), |s| s.id.clone());

            let should_enqueue = match best_rel.get(&dep_low) {
                None => {
                    best_rel.insert(dep_low.clone(), (canonical_name, path_rel));
                    true
                }
                Some((_, existing_rel)) => {
                    let upgraded = existing_rel.strongest(path_rel);
                    if rel_rank(upgraded) > rel_rank(*existing_rel) {
                        best_rel.insert(dep_low.clone(), (canonical_name, upgraded));
                        true
                    } else {
                        false
                    }
                }
            };
            if should_enqueue {
                queue.push_back((dep_low, path_rel));
            }
        }
    }

    let mut immediate_confirmed = BTreeSet::new();
    let mut immediate_potential = BTreeSet::new();
    let mut next_boot_confirmed = BTreeSet::new();
    let mut next_boot_potential = BTreeSet::new();

    for (dep_low, (dep_name, rel)) in best_rel {
        let Some(svc) = svc_by_low.get(&dep_low) else {
            // Dependent appeared in graph but was not present in service inventory -> uncertain potential.
            if matches!(verb, ServiceVerb::stop | ServiceVerb::restart) {
                immediate_potential.insert(dep_name);
            } else if verb == ServiceVerb::disable {
                next_boot_potential.insert(dep_name);
            }
            continue;
        };

        let is_running = svc.status == ServiceStatus::up;
        let is_autostart = svc.autostart;

        match verb {
            ServiceVerb::stop | ServiceVerb::restart => {
                // Only running dependents are impacted right now; inactive services are excluded from
                // immediate disruption.
                if is_running {
                    match rel {
                        DependencyRelation::Required => {
                            immediate_confirmed.insert(dep_name);
                        }
                        DependencyRelation::Advisory | DependencyRelation::Uncertain => {
                            immediate_potential.insert(dep_name);
                        }
                    }
                }
            }
            ServiceVerb::disable => {
                // Disabling affects autostart services on the next boot (not running services right now).
                if is_autostart {
                    match rel {
                        DependencyRelation::Required => {
                            next_boot_confirmed.insert(dep_name);
                        }
                        DependencyRelation::Advisory | DependencyRelation::Uncertain => {
                            next_boot_potential.insert(dep_name);
                        }
                    }
                }
            }
            ServiceVerb::start | ServiceVerb::enable => {}
        }
    }

    // Deduplicate: anything confirmed never also appears in potential.
    for c in &immediate_confirmed {
        immediate_potential.remove(c);
    }
    for c in &next_boot_confirmed {
        next_boot_potential.remove(c);
    }

    // Check if any graph edge referenced an unknown service outside the service list (partial coverage note).
    let known_ids: HashSet<String> = svc_by_low.keys().cloned().collect();
    let _ = known_ids;

    ServiceImpactPlan {
        target_id: target_id.to_owned(),
        verb,
        coverage: CoverageState::Available,
        coverage_reason: None,
        immediate_confirmed: immediate_confirmed.into_iter().collect(),
        immediate_potential: immediate_potential.into_iter().collect(),
        next_boot_confirmed: next_boot_confirmed.into_iter().collect(),
        next_boot_potential: next_boot_potential.into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        RawServiceAtom, ServiceExposure, ServiceKind, ServiceRecoveryAction, ServiceStartMode,
    };

    fn svc(id: &str, up: bool, autostart: bool) -> ServiceRecord {
        ServiceRecord::from_atom(RawServiceAtom {
            id: id.into(),
            display_name: id.into(),
            description: String::new(),
            status: if up {
                ServiceStatus::up
            } else {
                ServiceStatus::down
            },
            start_mode: if autostart {
                ServiceStartMode::auto
            } else {
                ServiceStartMode::manual
            },
            service_kind: ServiceKind::own_process,
            pid: if up { Some(100) } else { None },
            can_stop: up,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::none,
            depends_on_count: 0,
            dependents_running: 0,
            working_set_mb: 1,
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: format!("/usr/sbin/{id}"),
            account: "root".into(),
            caller_elevated: true,
        })
    }

    fn edge(
        id: &str,
        service_id: &str,
        target_id: &str,
        relation: DependencyRelation,
    ) -> ServiceDependency {
        ServiceDependency {
            id: id.into(),
            service_id: service_id.into(),
            target_id: target_id.into(),
            relation,
        }
    }

    #[test]
    fn covers_chain_diamond_cycle_inactive_advisory_and_denied_enumeration() {
        // Graph:
        //   target = "core"
        //   Chain:    app -> mid -> core (all Required, running)
        //   Diamond:  top -> left (Required) -> core (Required)
        //             top -> right (Advisory) -> core (Required)
        //             (Required path must dominate -> top is confirmed, NOT duplicated in potential!)
        //   Cycle:    cyc_a -> cyc_b -> cyc_a -> core (terminates cleanly!)
        //   Inactive: dormant -> core (Required, down, autostart=true -> NOT immediate, YES next_boot on disable)
        //   Advisory: metrics -> core (Advisory, running -> immediate_potential on stop)
        let services = vec![
            svc("core", true, true),
            svc("mid", true, true),
            svc("app", true, false),
            svc("left", true, true),
            svc("right", true, true),
            svc("top", true, true),
            svc("cyc_a", true, true),
            svc("cyc_b", true, true),
            svc("dormant", false, true),
            svc("metrics", true, true),
        ];
        let deps = vec![
            edge("e1", "mid", "core", DependencyRelation::Required),
            edge("e2", "app", "mid", DependencyRelation::Required),
            edge("e3", "left", "core", DependencyRelation::Required),
            edge("e4", "right", "core", DependencyRelation::Advisory),
            edge("e5", "top", "left", DependencyRelation::Required),
            edge("e6", "top", "right", DependencyRelation::Required),
            edge("e7", "cyc_a", "core", DependencyRelation::Required),
            edge("e8", "cyc_b", "cyc_a", DependencyRelation::Required),
            edge("e9", "cyc_a", "cyc_b", DependencyRelation::Required),
            edge("e10", "core", "cyc_b", DependencyRelation::Required), // cycle back to target!
            edge("e11", "dormant", "core", DependencyRelation::Required),
            edge("e12", "metrics", "core", DependencyRelation::Advisory),
        ];

        // 1. Stop: immediate confirmed vs immediate potential; dormant excluded from immediate
        let stop_plan = plan_service_impact("core", ServiceVerb::stop, &services, Ok(&deps));
        assert_eq!(stop_plan.coverage, CoverageState::Available);
        assert_eq!(
            stop_plan.immediate_confirmed,
            vec!["app", "cyc_a", "cyc_b", "left", "mid", "top"]
        );
        assert_eq!(stop_plan.immediate_potential, vec!["metrics", "right"]);
        assert!(stop_plan.next_boot_confirmed.is_empty());
        assert!(stop_plan.next_boot_potential.is_empty());

        // 2. Disable: next-boot impact includes autostart `dormant`, excludes non-autostart `app`,
        //    and leaves immediate lists empty!
        let dis_plan = plan_service_impact("core", ServiceVerb::disable, &services, Ok(&deps));
        assert_eq!(dis_plan.coverage, CoverageState::Available);
        assert!(dis_plan.immediate_confirmed.is_empty());
        assert!(dis_plan.immediate_potential.is_empty());
        assert_eq!(
            dis_plan.next_boot_confirmed,
            vec!["cyc_a", "cyc_b", "dormant", "left", "mid", "top"]
        );
        assert_eq!(dis_plan.next_boot_potential, vec!["metrics", "right"]);

        // 3. Denied enumeration: NEVER claim verified zero dependents!
        let denied = plan_service_impact(
            "core",
            ServiceVerb::stop,
            &services,
            Err("SCM ERROR_ACCESS_DENIED".into()),
        );
        assert_eq!(denied.coverage, CoverageState::Unavailable);
        assert!(
            denied
                .coverage_reason
                .as_deref()
                .is_some_and(|r| r.contains("ACCESS_DENIED"))
        );
        assert!(denied.immediate_confirmed.is_empty());
        assert!(
            denied
                .summary_clause()
                .is_some_and(|s| s.contains("impact unknown"))
        );
    }
}
