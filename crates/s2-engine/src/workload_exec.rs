#[cfg(feature = "fleet")]
use crate::{
    FleetProvider, PeerWorkloadEvidence, S2Response, WorkloadRecommendationReport, WorkloadSpec,
    assemble_machine_card_with_policy, classify_s2_error_for_fleet, collect_host_audit,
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
#[cfg(feature = "fleet")]
use std::collections::VecDeque;
#[cfg(feature = "fleet")]
use std::sync::Mutex;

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
        // Charge fleet query time against the available power window.
        let timed = live && spec.duration_secs.is_some();
        let at_completion = || {
            if timed {
                crate::adapter::now_epoch_ms()
            } else {
                now_ms
            }
        };
        let want_storage = spec.min_disk_mb.is_some();

        let local_card = || -> Result<MachineCard, S2Error> {
            let mut card = assemble_machine_card_with_policy(
                self.adapter.as_ref(),
                CardMode::Local,
                0,
                &self.policy(),
            )?;
            card.trust = CardTrust::Verified;
            Ok(card)
        };
        let local_evidence = |card: MachineCard| {
            let mut ev = PeerWorkloadEvidence {
                card,
                power: None,
                observed_at_ms: None,
                refreshed: false,
                refresh_error: None,
                memory_pools: None,
                storage_volumes: None,
                anomalies: collect_host_audit(self.adapter.as_ref())
                    .map(|b| b.doctor.findings)
                    .unwrap_or_default(),
            };
            let refresh = self.adapter.memory_pools().and_then(|pools| {
                ev.memory_pools = Some(pools);
                if want_storage {
                    ev.storage_volumes = Some(self.adapter.storage_volumes()?);
                }
                Ok(())
            });
            if let Err(e) = refresh {
                ev.refresh_error = Some((classify_s2_error_for_fleet(&e), e.to_string()));
            } else {
                ev.observed_at_ms = Some(now_ms);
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
                at_completion(),
                vec![local],
            ));
        }

        let mut cards = self.fleet.discover_cards()?;
        let local_id = self.fleet.local_fleet_id();
        let is_all = target_host.eq_ignore_ascii_case("all") || target_host == "*";
        // Koi never opens a member tunnel to self. A daemon may also miss its own
        // multicast advertisement. Only the authenticated local roster ID fills that slot.
        if let Some(id) = &local_id
            && (is_all || id.eq_ignore_ascii_case(target_host))
            && !cards.iter().any(|c| c.id.eq_ignore_ascii_case(id))
            && let Ok(mut card) = local_card()
        {
            card.id = id.clone();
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
                observed_at_ms: Some(now_ms),
                refreshed: true,
                power,
                refresh_error: None,
                memory_pools: Some(memory_pools),
                storage_volumes,
                anomalies,
            }
        };

        if work_items.len() <= 1 {
            for (idx, card) in work_items {
                slots[idx] = Some(refresh_one(card));
            }
        } else {
            let worker_count = work_items.len().clamp(1, DEFAULT_FLEET_MAX_CONCURRENCY);
            let queue = Mutex::new(VecDeque::from(work_items));
            let slots_mutex = Mutex::new(slots);

            std::thread::scope(|s| {
                for _ in 0..worker_count {
                    let queue_ref = &queue;
                    let slots_ref = &slots_mutex;
                    let refresh_ref = &refresh_one;
                    s.spawn(move || {
                        loop {
                            let next = {
                                let mut guard = queue_ref
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                guard.pop_front()
                            };
                            let Some((idx, card)) = next else {
                                break;
                            };
                            let ev = refresh_ref(card);
                            let mut out_guard = slots_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            out_guard[idx] = Some(ev);
                        }
                    });
                }
            });

            slots = slots_mutex
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        let evidences: Vec<PeerWorkloadEvidence> = slots.into_iter().flatten().collect();
        Ok(evaluate_workload_recommendations(
            target_host,
            spec,
            at_completion(),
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
