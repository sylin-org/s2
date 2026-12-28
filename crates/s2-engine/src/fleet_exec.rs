use crate::{
    DEFAULT_WIRE_LIMITS, FleetHostFailure, FleetHostResponse, S2Command, S2Engine, S2Error,
    S2Response, classify_s2_error_for_fleet, parse_command_str,
};
use linqr_wire::federated::{merge_responses, strip_fields};
use linqr_wire::{WireQuery, WireResponse};
use s2_spec::{
    DEFAULT_FLEET_MAX_CONCURRENCY, FleetAggregation, FleetFailureKind, FleetOrderScope,
    FleetPeerOutcome, FleetPeerStatus, MachineCard, ResourcePath, ResourceWireQuery,
    can_conclusively_prune_peer_for_vram, wire_filter_conclusively_requires_vram,
};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;

impl S2Engine {
    pub(super) fn execute_fleet(
        &self,
        target_host: &str,
        inner_cmd: &str,
    ) -> Result<S2Response, S2Error> {
        let (scope, stripped_cmd) = parse_fleet_scope_prefix(inner_cmd);
        self.execute_fleet_with_scope(target_host, stripped_cmd, scope)
    }

    /// Executes a fleet command or structured query across `target_host` (`all` / `*` or a specific
    /// peer ID) using an explicit [`FleetOrderScope`], sound capability pruning, and bounded
    /// concurrency (`DEFAULT_FLEET_MAX_CONCURRENCY`).
    pub fn execute_fleet_with_scope(
        &self,
        target_host: &str,
        inner_cmd: &str,
        scope: FleetOrderScope,
    ) -> Result<S2Response, S2Error> {
        let trimmed_cmd = inner_cmd.trim();
        let parsed_inner = parse_command_str(trimmed_cmd);
        let default_query = WireQuery::default();
        let request = match &parsed_inner {
            Ok(S2Command::NamespaceGet {
                path,
                query,
                details,
                mime_hint: None,
                capture_opts: None,
                ..
            }) if path.item_key.is_none()
                && (query.is_some() || scope == FleetOrderScope::Global) =>
            {
                ResourcePath::resolve(&path.canonical)
                    .filter(|r| r.node().schema.is_some())
                    .map(|r| (r, query.as_ref().unwrap_or(&default_query), None, *details))
            }
            Ok(S2Command::Query(dq)) if dq.having.is_none() => Some((
                dq.domain,
                &dq.wire_query,
                dq.point_key.clone(),
                dq.details || dq.point_key.is_some(),
            )),
            _ => None,
        };
        let global_query = if scope == FleetOrderScope::Global {
            let Some((resource, query, _, _)) = &request else {
                return Err(S2Error::Query {
                    domain: "system.peer.inventory".into(),
                    message: "global requires a typed collection or summary without having".into(),
                    hint: "Use per_host for singleton commands or having.".into(),
                });
            };
            let domain = &resource.name();
            // Validate composability before contacting any peers, even on an empty roster.
            merge_responses(query, Vec::new()).map_err(|e| global_error(domain, e))?;
            if query.skip.is_some_and(|s| s > 0) && query.order_by.is_empty() {
                return Err(S2Error::Query {
                    domain: (*domain).into(),
                    message: "deterministic global skip requires orderby".into(),
                    hint: "Add orderby before skip.".into(),
                });
            }
            if !self.fleet.supports_wire_query() {
                return Err(global_error(
                    domain,
                    "global groups and resources require WireQuery peers",
                ));
            }
            Some((*domain, *query))
        } else {
            None
        };

        let requires_vram = match &parsed_inner {
            Ok(S2Command::Query(dq)) if dq.domain == ResourcePath::COMPUTE_MEMORY_INVENTORY => dq
                .wire_query
                .filter
                .as_ref()
                .is_some_and(wire_filter_conclusively_requires_vram),
            _ => false,
        };

        // Build structured ResourceWireQuery when dispatching a supported collection query.
        let mut injected_sort_fields: Vec<&str> = Vec::new();
        let wire_req = request.filter(|_| self.fleet.supports_wire_query()).map(
            |(resource, query, key, details)| {
                let mut peer_wq = query.clone();
                if scope == FleetOrderScope::Global {
                    peer_wq.skip = None;
                    if query.group_by.is_some() {
                        // Local top groups can lose a global winner. Bound the full partials
                        // and reject a saturated peer below instead of assuming completeness.
                        peer_wq.take = Some(DEFAULT_WIRE_LIMITS.max_take);
                        peer_wq.order_by.clear();
                    } else if query.aggregate.is_none() && query.terminal.is_none() {
                        peer_wq.take = query.take.map(|take| {
                            query
                                .skip
                                .unwrap_or(0)
                                .saturating_add(take)
                                .min(DEFAULT_WIRE_LIMITS.max_take)
                        });
                        if let Some(sel) = &mut peer_wq.select {
                            for sort in &query.order_by {
                                if !sel.contains(&sort.field) {
                                    sel.push(sort.field.clone());
                                    injected_sort_fields.push(&sort.field);
                                }
                            }
                        }
                    }
                }
                ResourceWireQuery::new(resource, key, peer_wq, details)
            },
        );

        let (cards, discovery_failures) = self.fleet.discover_for_query(target_host)?;
        let is_all = target_host.eq_ignore_ascii_case("all") || target_host == "*";
        let prune_vram = is_all && requires_vram;

        enum PeerSlot {
            Skipped {
                host: String,
                reason: String,
            },
            Executed {
                host: String,
                outcome: Box<Result<S2Response, (FleetFailureKind, String)>>,
            },
        }

        let target_cards: Vec<MachineCard> = if is_all {
            cards
        } else {
            let matched = cards
                .into_iter()
                .find(|c| c.id.eq_ignore_ascii_case(target_host));
            match matched {
                Some(peer) => vec![peer],
                None if discovery_failures
                    .iter()
                    .any(|f| f.host.eq_ignore_ascii_case(target_host)) =>
                {
                    Vec::new()
                }
                None => {
                    return Err(S2Error::NotFound {
                        domain: "system.peer.inventory".into(),
                        id: target_host.to_owned(),
                    });
                }
            }
        };

        let total_slots = target_cards.len();
        let mut initial_slots: Vec<Option<PeerSlot>> = (0..total_slots).map(|_| None).collect();
        for failure in discovery_failures {
            if is_all || failure.host.eq_ignore_ascii_case(target_host) {
                initial_slots.push(Some(PeerSlot::Executed {
                    host: failure.host,
                    outcome: Box::new(Err((failure.kind, failure.error))),
                }));
            }
        }
        let mut work_items: Vec<(usize, &MachineCard)> = Vec::new();

        for (idx, card) in target_cards.iter().enumerate() {
            if prune_vram && let Some(reason) = can_conclusively_prune_peer_for_vram(card) {
                initial_slots[idx] = Some(PeerSlot::Skipped {
                    host: card.id.clone(),
                    reason,
                });
            } else {
                work_items.push((idx, card));
            }
        }

        // Preview and commit belong to the same destination. Keep a verified
        // self slot on this caller-scoped engine, including all policy, explicit
        // apply and native privilege checks. Remote relay opt-ins are independent.
        let local_operation = match &parsed_inner {
            Ok(S2Command::NamespaceSet { path, args, .. }) => s2_spec::Catalog::resolve(path)
                .is_some_and(|n| n.requires_apply(s2_spec::PolicyVerb::Write, args)),
            Ok(S2Command::NamespaceRun { path, args, .. }) => s2_spec::Catalog::resolve(path)
                .is_some_and(|n| n.requires_apply(s2_spec::PolicyVerb::Run, args)),
            _ => false,
        };
        // The signed roster includes this machine. A member tunnel to self
        // is deliberately impossible. Use the already authorized local
        // query, retaining the projection and global sort fields for this slot.
        let local_id = self.fleet.local_fleet_id();
        let exec_one = |peer: &MachineCard| -> Result<S2Response, (FleetFailureKind, String)> {
            if peer.trust == s2_spec::CardTrust::Verified
                && local_id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&peer.id))
                && let Ok(inner) = &parsed_inner
                && (local_operation
                    || matches!(
                        inner,
                        S2Command::Query(_)
                            | S2Command::Card
                            | S2Command::HostRollup
                            | S2Command::Doctor
                            | S2Command::NamespaceGet { .. }
                    ))
            {
                let result = if let Some(req) = &wire_req {
                    self.execute_wire_query_with_details(
                        req.resource,
                        req.wire_query.clone(),
                        req.point_key.as_deref(),
                        req.details,
                    )
                } else {
                    self.execute_str(trimmed_cmd)
                };
                return result.map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()));
            }
            if let Some(ref req) = wire_req {
                self.fleet.remote_wire_query(peer, req)
            } else {
                self.fleet
                    .remote_exec(peer, trimmed_cmd)
                    .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
            }
        };

        if work_items.len() <= 1 {
            for (idx, peer) in work_items {
                let outcome = exec_one(peer);
                initial_slots[idx] = Some(PeerSlot::Executed {
                    host: peer.id.clone(),
                    outcome: Box::new(outcome),
                });
            }
        } else {
            let worker_count = work_items.len().clamp(1, DEFAULT_FLEET_MAX_CONCURRENCY);
            let queue = Mutex::new(VecDeque::from(work_items));
            let slots_mutex = Mutex::new(initial_slots);

            std::thread::scope(|s| {
                for _ in 0..worker_count {
                    let queue_ref = &queue;
                    let slots_ref = &slots_mutex;
                    let exec_ref = &exec_one;
                    s.spawn(move || {
                        loop {
                            let next = {
                                let mut guard = queue_ref
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                guard.pop_front()
                            };
                            let Some((idx, peer)) = next else {
                                break;
                            };
                            let outcome = exec_ref(peer);
                            let mut out_guard = slots_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            out_guard[idx] = Some(PeerSlot::Executed {
                                host: peer.id.clone(),
                                outcome: Box::new(outcome),
                            });
                        }
                    });
                }
            });

            initial_slots = slots_mutex
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }

        let mut queried_hosts = Vec::new();
        let mut skipped_hosts = Vec::new();
        let mut results = Vec::new();
        let mut failures = Vec::new();
        let mut peer_outcomes = Vec::with_capacity(total_slots);

        for slot in initial_slots.into_iter().flatten() {
            match slot {
                PeerSlot::Skipped { host, reason } => {
                    skipped_hosts.push(host.clone());
                    peer_outcomes.push(FleetPeerOutcome {
                        host,
                        status: FleetPeerStatus::SkippedByCapability,
                        skip_reason: Some(reason),
                        failure_kind: None,
                        error: None,
                        row_count: None,
                    });
                }
                PeerSlot::Executed { host, outcome } => {
                    queried_hosts.push(host.clone());
                    match *outcome {
                        Ok(response) => {
                            let row_count = match &response {
                                S2Response::QueryResult { rows, .. } => Some(rows.len()),
                                S2Response::ScalarCount { count, .. } => {
                                    usize::try_from(*count).ok()
                                }
                                S2Response::ScalarExists { exists, .. } => {
                                    Some(usize::from(*exists))
                                }
                                _ => None,
                            };
                            peer_outcomes.push(FleetPeerOutcome {
                                host: host.clone(),
                                status: FleetPeerStatus::Queried,
                                skip_reason: None,
                                failure_kind: None,
                                error: None,
                                row_count,
                            });
                            results.push(FleetHostResponse { host, response });
                        }
                        Err((kind, error)) => {
                            peer_outcomes.push(FleetPeerOutcome {
                                host: host.clone(),
                                status: FleetPeerStatus::Failed,
                                skip_reason: None,
                                failure_kind: Some(kind),
                                error: Some(error.clone()),
                                row_count: None,
                            });
                            failures.push(FleetHostFailure { host, kind, error });
                        }
                    }
                }
            }
        }

        // An unavailable fleet is not evidence of a zero count or empty summary.
        let aggregation = global_query
            .filter(|_| !results.is_empty() || failures.is_empty())
            .map(|(domain, query)| {
                global_aggregation(domain, query, &mut results, &injected_sort_fields)
            })
            .transpose()?;

        Ok(S2Response::FleetResult {
            target: target_host.to_owned(),
            scope,
            queried_hosts,
            skipped_hosts,
            failures,
            results,
            peer_outcomes,
            aggregation,
        })
    }
}

/// Parses an optional leading fleet scope keyword (`global`, `scope=global`, `per_host`,
/// `scope=per_host`) from a `fleet/<target>` inner command string, defaulting to
/// [`FleetOrderScope::PerHost`].
pub fn parse_fleet_scope_prefix(inner_cmd: &str) -> (FleetOrderScope, &str) {
    let trimmed = inner_cmd.trim();
    if let Some((first, rest)) = split_first_whitespace_token(trimmed) {
        let rest_trimmed = rest.trim_start();
        if !rest_trimmed.is_empty() {
            if first.eq_ignore_ascii_case("global") || first.eq_ignore_ascii_case("scope=global") {
                return (FleetOrderScope::Global, rest_trimmed);
            }
            if first.eq_ignore_ascii_case("per_host")
                || first.eq_ignore_ascii_case("scope=per_host")
            {
                return (FleetOrderScope::PerHost, rest_trimmed);
            }
        }
    }
    (FleetOrderScope::PerHost, trimmed)
}

fn split_first_whitespace_token(s: &str) -> Option<(&str, &str)> {
    let idx = s.find(char::is_whitespace)?;
    Some((&s[..idx], &s[idx..]))
}

fn global_error(domain: &str, error: impl std::fmt::Display) -> S2Error {
    S2Error::Query {
        domain: domain.into(),
        message: format!("Cannot merge global fleet query: {error}"),
        hint: "Use per_host for independent answers, or merge count, sum, min or max.".into(),
    }
}

fn global_aggregation(
    domain: &str,
    query: &WireQuery,
    results: &mut [FleetHostResponse],
    injected: &[&str],
) -> Result<FleetAggregation, S2Error> {
    // Preserve the host tie-break without changing the public roster order.
    let mut peers: Vec<_> = results.iter_mut().collect();
    if !query.order_by.is_empty() {
        peers.sort_by(|a, b| a.host.cmp(&b.host));
    }
    let mut partials = Vec::with_capacity(peers.len());
    let mut answer = FleetAggregation {
        scope: FleetOrderScope::Global,
        total_rows: 0,
        returned_rows: 0,
        count: None,
        exists: None,
        rows: Vec::new(),
    };
    for peer in peers {
        partials.push(match &mut peer.response {
            S2Response::ScalarCount { count, .. } => WireResponse::Count(*count),
            S2Response::ScalarExists { exists, .. } => WireResponse::Exists(*exists),
            S2Response::QueryResult { rows, .. } if query.group_by.is_some() => {
                if rows.len() >= DEFAULT_WIRE_LIMITS.max_take {
                    return Err(global_error(
                        domain,
                        "peer group limit reached, completeness unknown",
                    ));
                }
                WireResponse::Groups(rows.clone())
            }
            S2Response::QueryResult { rows, .. } if query.aggregate.is_some() => {
                let [Value::Object(summary)] = rows.as_slice() else {
                    return Err(global_error(domain, "expected one summary per peer"));
                };
                WireResponse::Summary(summary.clone())
            }
            S2Response::QueryResult { rows, .. } => {
                answer.total_rows += rows.len();
                let partial = WireResponse::Rows(rows.clone());
                if !injected.is_empty() {
                    for row in rows {
                        strip_fields(row, injected);
                    }
                }
                partial
            }
            _ => return Err(global_error(domain, "unexpected peer response")),
        });
    }

    // Count unique groups before pagination for the fleet envelope.
    let unpaged;
    let merge_query = if query.group_by.is_some() {
        unpaged = WireQuery {
            skip: None,
            take: None,
            ..query.clone()
        };
        &unpaged
    } else {
        query
    };
    match merge_responses(merge_query, partials).map_err(|e| global_error(domain, e))? {
        WireResponse::Count(n) => answer.count = Some(n),
        WireResponse::Exists(found) => answer.exists = Some(found),
        WireResponse::Summary(row) => {
            answer.total_rows = 1;
            answer.rows.push(Value::Object(row));
        }
        WireResponse::Groups(rows) => {
            answer.total_rows = rows.len();
            answer.rows = rows
                .into_iter()
                .skip(query.skip.unwrap_or_default())
                .take(query.take.unwrap_or(usize::MAX))
                .collect();
        }
        WireResponse::Rows(mut rows) => {
            if !injected.is_empty() {
                for row in &mut rows {
                    strip_fields(row, injected);
                }
            }
            answer.rows = rows;
        }
        _ => return Err(global_error(domain, "unexpected merged response")),
    }
    answer.returned_rows = answer.rows.len();
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, FixtureFleetProvider};
    use std::sync::Arc;

    fn fleet() -> S2Engine {
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider))
    }

    fn global(command: &str) -> FleetAggregation {
        let S2Response::FleetResult {
            results,
            failures,
            aggregation: Some(merged),
            ..
        } = fleet().execute_str(command).unwrap()
        else {
            panic!("expected global fleet result")
        };
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(results.len(), 3);
        merged
    }

    #[test]
    fn fleet_global_group_by_and_aggregate_merges_across_peers() {
        let merged = global(concat!(
            "fleet/* global system.process.inventory groupby name aggregate ",
            r#"'{"n":{"op":"count"},"total":{"op":"sum","field":"pid"},"#,
            r#""lo":{"op":"min","field":"pid"},"hi":{"op":"max","field":"pid"}}'"#,
            " orderby n desc take 1",
        ));
        assert_eq!((merged.total_rows, merged.returned_rows), (1, 1));
        assert_eq!(
            merged.rows,
            [serde_json::json!({
                "name": "s2", "n": 3, "total": 3000, "lo": 1000, "hi": 1000
            })]
        );
    }

    #[test]
    fn fleet_global_summary_combines_peer_counts() {
        let merged = global("fleet/* global system.process.inventory aggregate count");
        assert_eq!(merged.rows, [serde_json::json!({"count": 3})]);
    }

    #[test]
    fn fleet_global_pages_after_combining_groups() {
        let merged = global(
            "fleet/* global system.process.inventory group_by name aggregate count orderby count desc skip 1 take 1",
        );
        assert_eq!((merged.total_rows, merged.returned_rows), (1, 0));
        assert!(merged.rows.is_empty());
    }

    #[test]
    fn fleet_global_refuses_avg_and_non_mergeable_queries() {
        for (clause, reason) in [
            (r#"aggregate '{"mean":{"op":"avg","field":"pid"}}'"#, "avg"),
            ("page", "pages"),
            ("cursor opaque", "pages"),
            ("distinct", "distinct"),
            ("per_group name orderby pid take 1", "per-group"),
        ] {
            let result =
                fleet().execute_str(&format!("fleet/* global system.process.inventory {clause}"));
            assert!(
                matches!(&result, Err(S2Error::Query { message, .. }) if message.contains(reason)),
                "{result:?}"
            );
        }
    }
}
