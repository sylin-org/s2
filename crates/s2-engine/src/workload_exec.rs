#[cfg(feature = "fleet")]
use crate::{
    FleetProvider, PeerWorkloadEvidence, S2Response, WorkloadRecommendationReport, WorkloadSpec,
    adapter::card_from_audit, classify_s2_error_for_fleet, collect_host_audit,
};
use crate::{S2Engine, S2Error};
#[cfg(feature = "fleet")]
use linqr_wire::WireQuery;
#[cfg(feature = "fleet")]
use s2_spec::{
    AnomalyFinding, CardHealth, CardMode, CardTrust, DEFAULT_FLEET_MAX_CONCURRENCY,
    FleetFailureKind, MachineCard, MemoryPool, ResourceWireQuery, StorageVolume,
    can_conclusively_prune_peer_for_vram, evaluate_workload_recommendations,
};
#[cfg(feature = "fleet")]
use serde_json::Value;

use linqr::prelude::*;

/// Pre-acquisition eligibility. Missing GPU evidence is not proof of absence.
#[derive(Clone, Debug, Default, Queryable)]
pub struct Candidate {
    pub id: String,
    pub verified: bool,
    pub gpu_excluded: bool,
}

impl S2Engine {
    pub fn candidate(id: String, verified: bool, gpu_excluded: bool) -> Candidate {
        Candidate {
            id,
            verified,
            gpu_excluded,
        }
    }

    pub fn workload_tier(require_verified: bool, require_gpu: bool) -> Rule<Candidate> {
        Candidate::rule(|c| (!require_verified || c.verified) && (!require_gpu || !c.gpu_excluded))
    }

    /// Return IDs gained and lost, in input order, without contacting any hosts.
    pub fn what_if_workload_diff(
        hosts: &[Candidate],
        current: &Rule<Candidate>,
        proposed: &Rule<Candidate>,
    ) -> Result<(Vec<String>, Vec<String>), S2Error> {
        let ids = |rule: Rule<Candidate>| {
            hosts
                .query(rule.test())
                .select(|c| c.id)
                .all()
                .map_err(workload_rule_error)
        };
        Ok((
            ids(proposed.except(current))?,
            ids(current.except(proposed))?,
        ))
    }
}

fn workload_rule_error(error: impl std::fmt::Display) -> S2Error {
    S2Error::Query {
        domain: "workload".into(),
        message: error.to_string(),
        hint: "Check the candidate eligibility rule.".into(),
    }
}

#[cfg(feature = "fleet")]
impl S2Engine {
    /// Evaluates read-only workload placement recommendations across `target_host`
    /// (`"this"`, `"all"`, `"*"`, or a single peer host ID) using the current wall clock.
    pub fn recommend_workload(
        &self,
        target_host: &str,
        spec: WorkloadSpec,
    ) -> Result<WorkloadRecommendationReport, S2Error> {
        self.recommend_workload_inner(target_host, spec, crate::adapter::now_epoch_ms(), true)
    }

    /// Evaluates read-only workload placement recommendations with an explicit observation clock
    /// (`now_ms`, Unix epoch ms) for deterministic testing and reproducible freshness enforcement.
    ///
    /// Strictly read-only: never reserves resources, launches workloads, installs software,
    /// or mutates host state.
    pub fn recommend_workload_at(
        &self,
        target_host: &str,
        spec: WorkloadSpec,
        now_ms: u64,
    ) -> Result<WorkloadRecommendationReport, S2Error> {
        self.recommend_workload_inner(target_host, spec, now_ms, false)
    }

    fn recommend_workload_inner(
        &self,
        target_host: &str,
        spec: WorkloadSpec,
        now_ms: u64,
        live: bool,
    ) -> Result<WorkloadRecommendationReport, S2Error> {
        // Use one clock for the start of each refresh and the final decision.
        let clock = || {
            if live {
                crate::adapter::now_epoch_ms()
            } else {
                now_ms
            }
        };
        let want_storage = spec.min_disk_mb.is_some();

        // Scope the sample to one authorized placement request. Reuse the
        // same facts, findings, and observation time for self and its card.
        let sample = std::sync::OnceLock::new();
        let audit = || sample.get_or_init(|| (clock(), collect_host_audit(self.adapter.as_ref())));
        let local_card = || -> Result<MachineCard, S2Error> {
            let bundle = audit().1.as_ref().map_err(Clone::clone)?;
            let mut card = card_from_audit(
                self.adapter.as_ref(),
                CardMode::Local,
                0,
                &self.policy(),
                bundle,
            );
            card.trust = CardTrust::Verified;
            Ok(card)
        };
        let local_evidence = |card: MachineCard| {
            let (sampled, bundle) = audit();
            let mut ev = PeerWorkloadEvidence {
                card,
                power: None,
                observed_at_ms: None,
                refreshed: false,
                refresh_error: None,
                memory_pools: None,
                storage_volumes: None,
                anomalies: Vec::new(),
            };
            let refresh = bundle.as_ref().map_err(Clone::clone).and_then(|b| {
                ev.anomalies = b.doctor.findings.clone();
                let require = |path: s2_spec::ResourcePath| {
                    let source = b
                        .doctor
                        .coverage
                        .sources
                        .iter()
                        .find(|s| s.domain == path.name());
                    if source.is_some_and(|s| s.state == s2_spec::CoverageState::Available) {
                        Ok(())
                    } else {
                        Err(S2Error::Adapter(
                            source
                                .and_then(|s| s.reason.clone())
                                .unwrap_or_else(|| format!("Missing evidence for {}", path.name())),
                        ))
                    }
                };
                require(s2_spec::ResourcePath::COMPUTE_MEMORY_INVENTORY)?;
                ev.memory_pools = Some(b.memory.clone());
                if want_storage {
                    require(s2_spec::ResourcePath::STORAGE_VOLUME_INVENTORY)?;
                    ev.storage_volumes = Some(b.storage.clone());
                }
                Ok(())
            });
            if let Err(e) = refresh {
                ev.refresh_error = Some((classify_s2_error_for_fleet(&e), e.to_string()));
            } else {
                ev.observed_at_ms = Some(*sampled);
                ev.refreshed = true;
                ev.power = self
                    .adapter
                    .power_readiness()
                    .ok()
                    .and_then(s2_spec::WorkloadPower::from_readiness);
            }
            ev
        };
        if target_host.eq_ignore_ascii_case("this") {
            let local = local_evidence(local_card()?);
            return Ok(evaluate_workload_recommendations(
                "this",
                spec,
                clock(),
                vec![local],
            ));
        }

        let (mut cards, failures) = self.fleet.discover_for_query(target_host)?;
        let local_id = self.fleet.local_fleet_id();
        let is_all = target_host.eq_ignore_ascii_case("all") || target_host == "*";
        if let Some(id) = crate::fleet_exec::missing_self_target(
            local_id.as_deref(),
            target_host,
            &cards,
            &failures,
        ) && let Ok(mut card) = local_card()
        {
            card.id = id.to_owned();
            cards.push(card);
        }
        let target_cards: Vec<MachineCard> = if is_all {
            cards
        } else {
            let matched = cards
                .into_iter()
                .find(|c| c.id.eq_ignore_ascii_case(target_host));
            let Some(peer) = matched else {
                return Err(S2Error::NotFound {
                    domain: "lan".into(),
                    id: target_host.to_owned(),
                });
            };
            vec![peer]
        };

        let total_slots = target_cards.len();
        let mut slots: Vec<Option<PeerWorkloadEvidence>> = (0..total_slots).map(|_| None).collect();
        let mut work_items: Vec<(usize, MachineCard)> = Vec::new();

        let require_gpu = spec.profile.requires_gpu();
        let eligible = Self::workload_tier(spec.require_verified, require_gpu);
        for (idx, card) in target_cards.into_iter().enumerate() {
            let candidate = Self::candidate(
                card.id.clone(),
                card.trust == CardTrust::Verified,
                require_gpu && can_conclusively_prune_peer_for_vram(&card).is_some(),
            );
            if !eligible.matches(&candidate).map_err(workload_rule_error)? {
                let observed_at_ms = if spec.require_verified && !candidate.verified {
                    self.fleet.peer_last_observed_ms(&card)
                } else {
                    Some(now_ms)
                };
                slots[idx] = Some(PeerWorkloadEvidence {
                    card,
                    observed_at_ms,
                    refreshed: false,
                    power: None,
                    refresh_error: None,
                    memory_pools: None,
                    storage_volumes: None,
                    anomalies: Vec::new(),
                });
            } else {
                work_items.push((idx, card));
            }
        }

        let refresh_one = |card: MachineCard| -> PeerWorkloadEvidence {
            if card.trust == CardTrust::Verified
                && local_id
                    .as_ref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&card.id))
            {
                return local_evidence(card);
            }
            let sampled = clock();
            let mem_res = fetch_peer_domain_rows::<MemoryPool>(
                self.fleet.as_ref(),
                &card,
                s2_spec::ResourcePath::COMPUTE_MEMORY_INVENTORY,
            );
            let memory_pools = match mem_res {
                Ok(pools) => pools,
                Err((kind, err)) => {
                    let observed_at_ms = self.fleet.peer_last_observed_ms(&card);
                    return PeerWorkloadEvidence {
                        card,
                        observed_at_ms,
                        refreshed: false,
                        power: None,
                        refresh_error: Some((kind, err)),
                        memory_pools: None,
                        storage_volumes: None,
                        anomalies: Vec::new(),
                    };
                }
            };

            let storage_volumes = if want_storage {
                match fetch_peer_domain_rows::<StorageVolume>(
                    self.fleet.as_ref(),
                    &card,
                    s2_spec::ResourcePath::STORAGE_VOLUME_INVENTORY,
                ) {
                    Ok(vols) => Some(vols),
                    Err((kind, err)) => {
                        let observed_at_ms = self.fleet.peer_last_observed_ms(&card);
                        return PeerWorkloadEvidence {
                            card,
                            observed_at_ms,
                            refreshed: false,
                            power: None,
                            refresh_error: Some((kind, err)),
                            memory_pools: Some(memory_pools),
                            storage_volumes: None,
                            anomalies: Vec::new(),
                        };
                    }
                }
            } else {
                None
            };

            let anomalies: Vec<AnomalyFinding> = if card.health == CardHealth::Attention {
                match self.fleet.remote_exec(&card, "doctor") {
                    Ok(S2Response::Doctor(report)) => report.findings,
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };

            // Namespace reads use the command transport. A denied or unsupported
            // read leaves the successful resource observations intact.
            let power = if card.trust == CardTrust::Verified {
                match self.fleet.remote_exec(&card, "power.readiness") {
                    Ok(S2Response::QueryResult {
                        domain, mut rows, ..
                    }) if domain == "system.power.readiness" && rows.len() == 1 => {
                        rows.pop().and_then(|row| serde_json::from_value(row).ok())
                    }
                    _ => None,
                }
            } else {
                None
            };
            PeerWorkloadEvidence {
                card,
                observed_at_ms: Some(sampled),
                refreshed: true,
                power,
                refresh_error: None,
                memory_pools: Some(memory_pools),
                storage_volumes,
                anomalies,
            }
        };

        let jobs = crate::schedule::indexed_map(
            work_items.iter().map(|(_, card)| card).collect(),
            DEFAULT_FLEET_MAX_CONCURRENCY,
            || false,
            |card| refresh_one(card.clone()),
        );
        for ((idx, card), result) in work_items.into_iter().zip(jobs) {
            slots[idx] = Some(result.unwrap_or_else(|message| PeerWorkloadEvidence {
                card,
                observed_at_ms: None,
                refreshed: false,
                power: None,
                refresh_error: Some((FleetFailureKind::TransportError, message.into())),
                memory_pools: None,
                storage_volumes: None,
                anomalies: Vec::new(),
            }));
        }
        let evidences: Vec<PeerWorkloadEvidence> = slots.into_iter().flatten().collect();
        Ok(evaluate_workload_recommendations(
            target_host,
            spec,
            clock(),
            evidences,
        ))
    }
}

#[cfg(feature = "fleet")]
fn fetch_peer_domain_rows<T: serde::de::DeserializeOwned>(
    fleet: &dyn FleetProvider,
    peer: &MachineCard,
    resource: s2_spec::ResourcePath,
) -> Result<Vec<T>, (FleetFailureKind, String)> {
    let domain = resource.name();
    let resp = if fleet.supports_wire_query() {
        let req = ResourceWireQuery::new(resource, None, WireQuery::default(), true);
        fleet.remote_wire_query(peer, &req)?
    } else {
        fleet
            .remote_exec(peer, domain)
            .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))?
    };

    match resp {
        S2Response::QueryResult { rows, .. } => {
            serde_json::from_value(Value::Array(rows)).map_err(|e| {
                (
                    FleetFailureKind::InvalidResponse,
                    format!("failed to decode `{domain}` rows from `{}`: {e}", peer.id),
                )
            })
        }
        other => Err((
            FleetFailureKind::InvalidResponse,
            format!(
                "unexpected `{domain}` response from `{}`: expected QueryResult, got {other:?}",
                peer.id
            ),
        )),
    }
}
