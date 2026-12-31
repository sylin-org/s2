use crate::{
    DEFAULT_WIRE_LIMITS, FleetHostFailure, FleetHostResponse, S2Command, S2Engine, S2Error,
    S2Response, classify_s2_error_for_fleet, parse_command_str,
};
use futures_util::{FutureExt, StreamExt};
use linqr_wire::federated::strip_fields;
use linqr_wire::{WireQuery, WireResponse};
use s2_spec::{
    DEFAULT_FLEET_MAX_CONCURRENCY, FleetAggregation, FleetFailureKind, FleetOrderScope,
    FleetPeerOutcome, FleetPeerStatus, MachineCard, ResourcePath, ResourceWireQuery, TrustRing,
    can_conclusively_prune_peer_for_vram, wire_filter_conclusively_requires_vram,
};
use serde_json::Value;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

const FLEET_DEADLINE: Duration = Duration::from_secs(90);
/// Terminal accounting survives consumption without retaining response payloads.
#[derive(Default)]
pub struct FleetSummary {
    pub queried_hosts: Vec<String>,
    pub skipped_hosts: Vec<String>,
    pub failures: Vec<FleetHostFailure>,
    pub peer_outcomes: Vec<FleetPeerOutcome>,
}

type Reply = Result<S2Response, (FleetFailureKind, String)>;
enum Participant {
    Local,
    Member(crate::MemberCall),
    Provider(Box<MachineCard>),
    Failed(FleetFailureKind, String),
    Skip(String),
}

/// A verified local roster identity is sufficient for a self read even
/// when multicast did not loop back. Never replace a card or a denial.
pub(crate) fn missing_self_target<'a>(
    local: Option<&'a str>,
    target: &str,
    cards: &[MachineCard],
    failures: &[FleetHostFailure],
) -> Option<&'a str> {
    local.filter(|id| {
        !id.is_empty()
            && (target.eq_ignore_ascii_case("all")
                || target == "*"
                || target.eq_ignore_ascii_case(id))
            && !cards.iter().any(|card| card.id.eq_ignore_ascii_case(id))
            && !failures
                .iter()
                .any(|failure| failure.host.eq_ignore_ascii_case(id))
    })
}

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
        let (summary, results, aggregation) = crate::schedule::wait(self.run_fleet(
            target_host,
            inner_cmd,
            scope,
            FLEET_DEADLINE,
            None::<fn(&FleetHostResponse) -> bool>,
        ))?;
        Ok(S2Response::FleetResult {
            target: target_host.into(),
            scope,
            results,
            aggregation,
            queried_hosts: summary.queried_hosts,
            skipped_hosts: summary.skipped_hosts,
            failures: summary.failures,
            peer_outcomes: summary.peer_outcomes,
        })
    }

    /// Observe authorized, complete per-host answers. Returning false cancels
    /// the remaining source. Global partials are never externally observable.
    pub async fn observe_fleet(
        &self,
        command: &S2Command,
        receive: impl FnMut(&FleetHostResponse) -> bool,
    ) -> Result<FleetSummary, S2Error> {
        command
            .plan()?
            .authorize(self, self.caller_ring, self.caller_read_only)?;
        let S2Command::FleetExec {
            target_host,
            inner_cmd,
            ..
        } = command
        else {
            return Err(S2Error::Adapter("expected a fleet command".into()));
        };
        let (scope, text) = parse_fleet_scope_prefix(inner_cmd);
        if scope != FleetOrderScope::PerHost {
            return Err(global_error(
                "system.peer.inventory",
                "global answers require collection",
            ));
        }
        let (summary, _, _) = self
            .run_fleet(target_host, text, scope, FLEET_DEADLINE, Some(receive))
            .await?;
        Ok(summary)
    }

    async fn run_fleet(
        &self,
        target_host: &str,
        inner_cmd: &str,
        scope: FleetOrderScope,
        budget: Duration,
        mut receive: Option<impl FnMut(&FleetHostResponse) -> bool>,
    ) -> Result<
        (
            FleetSummary,
            Vec<FleetHostResponse>,
            Option<FleetAggregation>,
        ),
        S2Error,
    > {
        let deadline = Instant::now() + budget;
        let trimmed_cmd = inner_cmd.trim();
        let parsed_inner = parse_command_str(trimmed_cmd)?;
        let member_plan = parsed_inner.plan_member()?;
        member_plan.authorize(self, self.caller_ring, self.caller_read_only)?;
        let default_query = WireQuery::default();
        let request = match &parsed_inner {
            S2Command::NamespaceGet {
                path,
                query,
                details,
                mime_hint: None,
                capture_opts: None,
                ..
            } if path.item_key.is_none()
                && (query.is_some() || scope == FleetOrderScope::Global) =>
            {
                ResourcePath::resolve(&path.canonical)
                    .filter(|r| r.node().schema.is_some())
                    .map(|r| (r, query.as_ref().unwrap_or(&default_query), None, *details))
            }
            S2Command::Query(dq) if dq.having.is_none() => Some((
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
            let domain = resource.name();
            // Reject peer-local shapes before compilation so their diagnostics
            // describe the fleet restriction even on an empty roster.
            if query.page || query.cursor.is_some() || query.distinct || query.per_group.is_some() {
                return Err(global_error(
                    domain,
                    "cannot merge pages, distinct values or per-group windows",
                ));
            }
            // Validate composability before contacting any peers, even on an empty roster.
            resource
                .node()
                .merge_global(self.caller_ring, query, DEFAULT_WIRE_LIMITS, Vec::new())
                .map_err(|e| global_error(domain, e))?;
            if query.skip.is_some_and(|s| s > 0) && query.order_by.is_empty() {
                return Err(S2Error::Query {
                    domain: domain.into(),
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
            Some((*resource, *query, global_prefix(domain, query)?))
        } else {
            None
        };

        let requires_vram = match &parsed_inner {
            S2Command::Query(dq) if dq.domain == ResourcePath::COMPUTE_MEMORY_INVENTORY => dq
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
                if let Some((_, _, prefix)) = global_query {
                    peer_wq.skip = None;
                    if query.group_by.is_some() {
                        // Local top groups can lose a global winner. Bound the full partials
                        // and reject a saturated peer below instead of assuming completeness.
                        peer_wq.take = Some(DEFAULT_WIRE_LIMITS.max_take);
                        peer_wq.order_by.clear();
                    } else if query.aggregate.is_none() && query.terminal.is_none() {
                        peer_wq.take = prefix;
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

        let revision = self.policy_revision();
        let wake_source = match &parsed_inner {
            S2Command::NamespaceGet {
                path,
                query,
                mime_hint: None,
                capture_opts: None,
                ..
            } if path.item_key.is_none() && query.as_ref().is_none_or(|q| q == &default_query) => {
                Some(path.canonical.as_str())
            }
            S2Command::Query(dq)
                if dq.point_key.is_none()
                    && dq.having.is_none()
                    && dq.wire_query == default_query =>
            {
                Some(dq.domain.name())
            }
            _ => None,
        }
        .filter(|source| {
            matches!(
                *source,
                "system.power" | "system.power.wake_on_lan.inventory"
            )
        });
        let provider = self.fleet.clone();
        let selection = target_host.to_owned();
        let require_cards = wake_source.is_some();
        let crate::FleetRoster {
            cards,
            failures: discovery_failures,
            local_id,
            mut members,
        } = timeout_at(
            deadline,
            crate::schedule::blocking(move || provider.roster(&selection, require_cards)),
        )
        .await
        .map_err(|_| S2Error::Adapter("fleet deadline expired during discovery".into()))?
        .map_err(|_| S2Error::Adapter("fleet discovery worker failed".into()))??;
        // Only unique identities from this discovery pass may update the local cache.
        let mut verified = std::collections::HashMap::new();
        if wake_source.is_some() {
            for peer in &cards {
                let id = crate::operator::normalize_wol_host_key(&peer.id);
                let eligible = peer.trust == s2_spec::CardTrust::Verified
                    && peer.coverage == s2_spec::CoverageState::Available;
                verified
                    .entry(id)
                    .and_modify(|v| *v = false)
                    .or_insert(eligible);
            }
            for peer in &discovery_failures {
                verified.remove(&crate::operator::normalize_wol_host_key(&peer.host));
            }
        }
        let is_all = target_host.eq_ignore_ascii_case("all") || target_host == "*";
        let prune_vram = is_all && requires_vram;

        let local_read = !member_plan.mutates() && !member_plan.streams();
        let missing_local = missing_self_target(
            local_id.as_deref(),
            target_host,
            &cards,
            &discovery_failures,
        )
        .filter(|_| local_read);
        let selected = |id: &str| is_all || id.eq_ignore_ascii_case(target_host);
        let mut participants = Vec::new();
        for card in cards.into_iter().filter(|c| selected(&c.id)) {
            let id = card.id.clone();
            let route = members.remove(&id);
            let job =
                if prune_vram && let Some(reason) = can_conclusively_prune_peer_for_vram(&card) {
                    Participant::Skip(reason)
                } else if local_read
                    && card.trust == s2_spec::CardTrust::Verified
                    && local_id
                        .as_deref()
                        .is_some_and(|name| name.eq_ignore_ascii_case(&id))
                {
                    Participant::Local
                } else if let Some(call) = route {
                    Participant::Member(call)
                } else {
                    Participant::Provider(Box::new(card))
                };
            participants.push((id, job));
        }
        for (name, call) in members {
            if selected(&name) {
                participants.push((name, Participant::Member(call)));
            }
        }
        if participants
            .iter()
            .any(|(_, p)| matches!(p, Participant::Member(_)))
        {
            participants.sort_by(|a, b| a.0.cmp(&b.0));
        }
        for failure in discovery_failures {
            if selected(&failure.host) {
                participants.push((
                    failure.host,
                    Participant::Failed(failure.kind, failure.error),
                ));
            }
        }
        if let Some(name) = missing_local {
            participants.push((name.to_owned(), Participant::Local));
        }
        if !is_all && participants.is_empty() {
            return Err(S2Error::NotFound {
                domain: "system.peer.inventory".into(),
                id: target_host.into(),
            });
        }

        let mut completed = Vec::with_capacity(participants.len());
        let dispatch = |(index, (host, job))| {
            let req = wire_req.as_ref();
            let command = &parsed_inner;
            async move {
                let local = matches!(job, Participant::Local);
                let work = async {
                    match job {
                        Participant::Skip(reason) => return Err(reason),
                        Participant::Failed(kind, error) => return Ok(Err((kind, error))),
                        _ => {}
                    }
                    if Instant::now() >= deadline {
                        return Ok(Err((
                            FleetFailureKind::Timeout,
                            "deadline expired before dispatch".into(),
                        )));
                    }
                    let perform = async {
                        if let Participant::Member(call) = job {
                            return call(trimmed_cmd, req).await;
                        }
                        let engine = self.clone();
                        let req = req.cloned();
                        let command = command.clone();
                        let text = trimmed_cmd.to_owned();
                        crate::schedule::blocking(move || -> Reply {
                            if Instant::now() >= deadline {
                                return Err((
                                    FleetFailureKind::Timeout,
                                    "deadline expired before dispatch".into(),
                                ));
                            }
                            let result = if let Participant::Provider(peer) = job {
                                if let Some(req) = req {
                                    return engine.fleet.remote_wire_query(&peer, &req);
                                }
                                engine.fleet.remote_exec(&peer, &text)
                            } else if let Some(req) = req {
                                engine.execute_wire_query_with_details(
                                    req.resource,
                                    req.wire_query,
                                    req.point_key.as_deref(),
                                    req.details,
                                )
                            } else {
                                engine.execute_command(command)
                            };
                            result.map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
                        })
                        .await
                        .unwrap_or_else(|_| {
                            Err((FleetFailureKind::TransportError, "worker panicked".into()))
                        })
                    };
                    Ok(timeout_at(deadline, perform).await.unwrap_or_else(|_| {
                        Err((
                            FleetFailureKind::Timeout,
                            "deadline expired after dispatch, outcome unknown".into(),
                        ))
                    }))
                };
                let outcome = std::panic::AssertUnwindSafe(work)
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| {
                        Ok(Err((
                            FleetFailureKind::TransportError,
                            "worker panicked".into(),
                        )))
                    });
                (index, host, local, outcome)
            }
        };
        let arrivals = crate::schedule::completions(
            participants.into_iter().enumerate(),
            DEFAULT_FLEET_MAX_CONCURRENCY,
            dispatch,
        );
        tokio::pin!(arrivals);
        while let Some((index, host, local_read, outcome)) = arrivals.next().await {
            let mut record = FleetPeerOutcome {
                host,
                status: FleetPeerStatus::Queried,
                skip_reason: None,
                failure_kind: None,
                error: None,
                row_count: None,
            };
            let mut retained = None;
            match outcome {
                Err(reason) => {
                    record.status = FleetPeerStatus::SkippedByCapability;
                    record.skip_reason = Some(reason);
                }
                Ok(Err((kind, error))) => {
                    record.status = FleetPeerStatus::Failed;
                    record.failure_kind = Some(kind);
                    record.error = Some(error);
                }
                Ok(Ok(response)) => {
                    let item = FleetHostResponse {
                        host: record.host.clone(),
                        local_read,
                        response,
                    };
                    record.row_count = match &item.response {
                        S2Response::QueryResult { rows, .. } => Some(rows.len()),
                        S2Response::SelectionActionReceipt(r) => Some(r.matched_count),
                        S2Response::ScalarCount { count, .. } => usize::try_from(*count).ok(),
                        S2Response::ScalarExists { exists, .. } => Some(usize::from(*exists)),
                        _ => None,
                    };

                    if let Some(consume) = &mut receive
                        && !consume(&item)
                    {
                        return Err(S2Error::Adapter("fleet consumer closed".into()));
                    }
                    if receive.is_none() || wake_source.is_some() {
                        retained = Some(item);
                    }
                }
            }
            completed.push((index, record, retained));
        }
        completed.sort_unstable_by_key(|(index, _, _)| *index);
        let mut summary = FleetSummary::default();
        let mut results = Vec::new();
        for (_, record, item) in completed {
            if record.status == FleetPeerStatus::SkippedByCapability {
                summary.skipped_hosts.push(record.host.clone());
            } else {
                summary.queried_hosts.push(record.host.clone());
            }
            if let (Some(kind), Some(error)) = (record.failure_kind, &record.error) {
                summary.failures.push(FleetHostFailure {
                    host: record.host.clone(),
                    kind,
                    error: error.clone(),
                });
            }
            summary.peer_outcomes.push(record);
            results.extend(item);
        }

        if let Some(source) = wake_source {
            for item in &results {
                let id = crate::operator::normalize_wol_host_key(&item.host);
                if !matches!(verified.get(&id), Some(true))
                    || local_id
                        .as_ref()
                        .is_some_and(|name| crate::operator::normalize_wol_host_key(name) == id)
                {
                    continue;
                }
                let Some(nics) = complete_wake_observation(source, &item.response) else {
                    continue;
                };
                let Ok(entry) = crate::WolCache::candidate(&item.host, None, &nics) else {
                    continue;
                };
                let policy = self
                    .policy
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if revision.has_changed().unwrap_or(true)
                    || [
                        "system.power.wake_on_lan.inventory",
                        "system.power.wake_on_lan.cache",
                    ]
                    .iter()
                    .any(|name| {
                        policy
                            .check(
                                name,
                                s2_spec::PolicyVerb::Read,
                                self.caller_ring,
                                self.caller_read_only,
                            )
                            .is_err()
                    })
                {
                    break;
                }
                if let Err(error) = self.wol_cache.upsert(entry) {
                    tracing::warn!(%error,"Could not persist verified Wake-on-LAN observation");
                }
            }
        }

        // An unavailable fleet is not evidence of a zero count or empty summary.
        let aggregation = global_query
            .filter(|_| !results.is_empty() || summary.failures.is_empty())
            .map(|(resource, query, _)| {
                global_aggregation(
                    resource,
                    self.caller_ring,
                    query,
                    &mut results,
                    &injected_sort_fields,
                )
            })
            .transpose()?;

        Ok((summary, results, aggregation))
    }
}

fn complete_wake_observation(
    source: &str,
    response: &S2Response,
) -> Option<Vec<s2_spec::WolNicInfo>> {
    let raw = match response {
        S2Response::NamespaceRead(report)
            if source == "system.power" && report.namespace == source =>
        {
            let s2_spec::NamespaceValue::Subtree { entries } = &report.value else {
                return None;
            };
            if entries
                .get("complete")
                .is_some_and(|v| v != &Value::Bool(true))
            {
                return None;
            }
            entries.get("wol_nics")?.clone()
        }
        S2Response::QueryResult {
            domain,
            rows,
            count,
            total_unfiltered,
            applied_wire_query,
            evidence,
            ..
        } if source == "system.power.wake_on_lan.inventory"
            && domain == source
            && *count == rows.len()
            && count == total_unfiltered
            && *applied_wire_query == WireQuery::default()
            && !evidence.as_ref().is_some_and(|e| e.gap.is_some()) =>
        {
            Value::Array(rows.clone())
        }
        _ => return None,
    };
    let rows = raw.as_array()?;
    if rows.is_empty() || rows.len() > 256 {
        return None;
    }
    let nics: Vec<s2_spec::WolNicInfo> = serde_json::from_value(raw).ok()?;
    let mut names = std::collections::HashSet::new();
    if nics.iter().any(|nic| {
        nic.interface.trim().is_empty()
            || !names.insert(&nic.interface)
            || s2_spec::parse_mac_address(&nic.mac).is_err()
    }) {
        return None;
    }
    Some(nics)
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

/// Each peer may hold the entire requested page, including the skipped prefix.
fn global_prefix(domain: &str, query: &WireQuery) -> Result<Option<usize>, S2Error> {
    if query.group_by.is_some() || query.aggregate.is_some() || query.terminal.is_some() {
        return Ok(None);
    }
    let skip = query.skip.unwrap_or(0);
    let effective_take = query.take.unwrap_or(DEFAULT_WIRE_LIMITS.default_take);
    let limit = DEFAULT_WIRE_LIMITS.max_take;
    let needed = skip
        .checked_add(effective_take)
        .filter(|n| *n <= limit)
        .ok_or_else(|| S2Error::Query {
            domain: domain.into(),
            message: format!("Global skip + take exceeds the {limit} row peer limit"),
            hint: format!("Reduce skip or take so their sum is at most {limit}."),
        })?;
    // Even the default window is a row request. An empty wire query
    // on a singleton such as host.card requests its document form.
    Ok(Some(needed))
}

fn global_aggregation(
    resource: ResourcePath,
    ring: TrustRing,
    query: &WireQuery,
    results: &mut [FleetHostResponse],
    injected: &[&str],
) -> Result<FleetAggregation, S2Error> {
    let domain = resource.name();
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
    let mut limits = DEFAULT_WIRE_LIMITS;
    let merge_query = if query.group_by.is_some() {
        limits.default_take = limits.max_take;
        unpaged = WireQuery {
            skip: None,
            take: None,
            ..query.clone()
        };
        &unpaged
    } else {
        query
    };
    match resource
        .node()
        .merge_global(ring, merge_query, limits, partials)
        .map_err(|e| global_error(domain, e))?
    {
        WireResponse::Count(n) => answer.count = Some(n),
        WireResponse::Exists(found) => answer.exists = Some(found),
        WireResponse::Summary(row) => {
            answer.total_rows = 1;
            answer.rows.push(Value::Object(row));
        }
        WireResponse::Groups(rows) => {
            if rows.len() >= limits.max_take {
                return Err(global_error(
                    domain,
                    "merged group limit reached, completeness unknown",
                ));
            }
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

    #[test]
    fn incomplete_or_ambiguous_wake_reports_are_not_learnable() {
        let mut report = fleet().execute_str("get power").unwrap();
        assert!(complete_wake_observation("system.power", &report).is_some());
        let S2Response::NamespaceRead(read) = &mut report else {
            unreachable!()
        };
        let s2_spec::NamespaceValue::Subtree { entries } = &mut read.value else {
            unreachable!()
        };
        entries.insert("complete".into(), Value::Bool(false));
        assert!(complete_wake_observation("system.power", &report).is_none());
        let S2Response::NamespaceRead(read) = &mut report else {
            unreachable!()
        };
        let s2_spec::NamespaceValue::Subtree { entries } = &mut read.value else {
            unreachable!()
        };
        entries.remove("complete");
        let rows = entries.get_mut("wol_nics").unwrap().as_array_mut().unwrap();
        rows.push(rows[0].clone());
        assert!(complete_wake_observation("system.power", &report).is_none());
    }

    struct Gated(std::sync::Arc<tokio::sync::Notify>);
    impl crate::FleetProvider for Gated {
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            panic!("no cards needed")
        }
        fn remote_exec(&self, _: &MachineCard, _: &str) -> Result<S2Response, S2Error> {
            panic!("bound member")
        }
        fn roster(&self, _: &str, require: bool) -> Result<crate::FleetRoster, S2Error> {
            assert!(!require);
            let mut view = crate::FleetRoster::default();
            for id in ["a-slow", "b-fast"] {
                let signal = self.0.clone();
                view.members.insert(
                    id.into(),
                    Box::new(move |_, _| {
                        Box::pin(async move {
                            if id == "a-slow" {
                                signal.notified().await;
                            }
                            Ok(S2Response::ScalarCount {
                                domain: "system.service.inventory".into(),
                                count: 0,
                            })
                        })
                    }),
                );
            }
            Ok(view)
        }
    }

    #[tokio::test]
    async fn completions_release_laggard_without_reordering_the_document() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let engine =
            S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(Gated(gate.clone())));
        let mut seen = vec![];
        let cmd = parse_command_str("fleet/all service.inventory count").unwrap();
        let response = tokio::time::timeout(
            Duration::from_secs(4),
            engine.observe_fleet(&cmd, |item| {
                seen.push(item.host.clone());
                if item.host == "b-fast" {
                    gate.notify_one();
                }
                true
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(seen, ["b-fast", "a-slow"]);
        assert_eq!(response.queried_hosts, ["a-slow", "b-fast"]);
        assert!(response.failures.is_empty());
        gate.notify_one();
        let S2Response::FleetResult { results, .. } = engine.execute_command(cmd.clone()).unwrap()
        else {
            panic!()
        };
        assert_eq!(results[0].host, "a-slow");
        let cancelled = engine.observe_fleet(&cmd, |_| false).await;
        assert!(cancelled.is_err());
    }

    #[tokio::test]
    async fn deadline_retains_fast_peer_and_global_never_exposes_partials() {
        let engine = S2Engine::isolated_with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(Gated(Arc::new(tokio::sync::Notify::new()))),
        );
        let response = engine
            .run_fleet(
                "all",
                "service.inventory count",
                FleetOrderScope::PerHost,
                Duration::from_secs(1),
                Some(|item: &FleetHostResponse| {
                    assert_eq!(item.host, "b-fast");
                    true
                }),
            )
            .await
            .unwrap();
        let (summary, retained, _) = response;
        assert!(retained.is_empty());
        assert_eq!(summary.failures[0].kind, FleetFailureKind::Timeout);
        let cmd =
            parse_command_str("fleet/all global service.inventory orderby id take 1 select status")
                .unwrap();
        assert!(
            fleet()
                .observe_fleet(&cmd, |_| panic!("raw partial escaped"))
                .await
                .is_err()
        );
    }

    #[test]
    fn empty_answers_are_still_terminal_peer_outcomes() {
        let S2Response::FleetResult {
            results,
            peer_outcomes,
            failures,
            ..
        } = fleet()
            .execute_str("fleet/all service.inventory where id=missing-xyz")
            .unwrap()
        else {
            panic!()
        };
        assert!(failures.is_empty());
        assert_eq!(results.len(), 3);
        assert_eq!(peer_outcomes.len(), results.len());
        assert!(
            peer_outcomes
                .iter()
                .all(|o| o.row_count == Some(0) && o.status == FleetPeerStatus::Queried)
        );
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
    fn global_service_pages_follow_typed_order() {
        let up = serde_json::json!({"id": "s2d", "status": "up"});
        let down = serde_json::json!({"id": "backupd", "status": "down"});
        let asc = [&up, &up, &up, &down];
        let desc = [&down, &up, &up, &up];
        for (order, expected) in [("status", asc), ("status desc", desc), ("id", desc)] {
            for (window, len) in [("take 1", 1), ("take 2", 2), ("", 4)] {
                let result = global(&format!(
                    "fleet/* global service.inventory orderby {order} {window} select id,status"
                ));
                assert_eq!(
                    result.rows.iter().collect::<Vec<_>>(),
                    expected[..len],
                    "{order} {window}"
                );
            }
        }
        let pages: Vec<_> = (0..4).flat_map(|skip| {
            global(&format!(
                "fleet/* global service.inventory orderby status skip {skip} take 1 select id,status"
            )).rows
        }).collect();
        assert_eq!(pages.iter().collect::<Vec<_>>(), asc);
    }

    #[test]
    fn global_projection_strips_sort_keys_on_both_surfaces() {
        let S2Response::FleetResult {
            results,
            aggregation: Some(merged),
            failures,
            ..
        } = fleet()
            .execute_str("fleet/* global service.inventory orderby status take 2 select id")
            .unwrap()
        else {
            panic!("expected fleet merge")
        };
        assert!(failures.is_empty());
        assert_eq!(results.len(), 3);
        assert_eq!(
            merged.rows,
            [
                serde_json::json!({"id":"s2d"}),
                serde_json::json!({"id":"s2d"})
            ]
        );
        for result in results {
            let S2Response::QueryResult { rows, .. } = result.response else {
                panic!("expected peer rows")
            };
            assert!(!rows.is_empty());
            for row in rows {
                assert_eq!(row, serde_json::json!({"id":row["id"]}));
            }
        }
    }

    fn partial(host: &str, domain: ResourcePath, rows: Vec<Value>) -> FleetHostResponse {
        FleetHostResponse {
            local_read: false,
            host: host.into(),
            response: S2Response::QueryResult {
                domain: domain.name().into(),
                archetype: "Resource".into(),
                count: rows.len(),
                total_unfiltered: rows.len(),
                rows,
                details: false,
                evidence: None,
                applied_wire_query: WireQuery::default(),
            },
        }
    }

    #[test]
    fn service_ties_use_host_order_without_reordering_the_roster() {
        let path = ResourcePath::SERVICE_INVENTORY;
        let query: WireQuery = serde_json::from_value(serde_json::json!({
            "order_by":[{"field":"status"}], "select":["id"]
        }))
        .unwrap();
        let mut peers = [
            partial(
                "b",
                path,
                vec![serde_json::json!({"id":"first","status":"up"})],
            ),
            partial(
                "a",
                path,
                vec![serde_json::json!({"id":"last","status":"up"})],
            ),
        ];
        let result =
            global_aggregation(path, TrustRing::Mesh, &query, &mut peers, &["status"]).unwrap();
        assert_eq!(
            result.rows,
            [
                serde_json::json!({"id":"last"}),
                serde_json::json!({"id":"first"})
            ]
        );
        assert_eq!(peers[0].host, "b");
    }

    #[test]
    fn skipped_rows_extend_the_default_peer_window() {
        let S2Response::FleetResult {
            results, failures, ..
        } = fleet()
            .execute_str("fleet/* global service.inventory orderby status skip 10")
            .unwrap()
        else {
            panic!("expected fleet result")
        };
        assert!(failures.is_empty());
        assert_eq!(results.len(), 3);
        for result in results {
            let S2Response::QueryResult {
                applied_wire_query, ..
            } = result.response
            else {
                panic!("expected rows")
            };
            assert_eq!(applied_wire_query.skip, None);
            assert_eq!(applied_wire_query.take, Some(1010));
        }
        let overflow = WireQuery {
            skip: Some(usize::MAX),
            take: Some(1),
            ..WireQuery::default()
        };
        assert!(matches!(
            global_prefix("service", &overflow),
            Err(S2Error::Query { .. })
        ));
    }

    #[test]
    fn global_preflight_refuses_oversize_or_denied_queries_before_discovery() {
        struct NoContact;
        impl crate::FleetProvider for NoContact {
            fn supports_wire_query(&self) -> bool {
                true
            }
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                panic!("unexpected discovery")
            }
            fn remote_exec(&self, _: &MachineCard, _: &str) -> Result<S2Response, S2Error> {
                panic!("unexpected peer call")
            }
        }
        let engine = S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(NoContact))
            .for_caller(TrustRing::Mesh, false);
        for clause in [
            "orderby status skip 4900 take 200",
            "orderby status skip 4001",
            "orderby binary_path select id",
            "where account=root select id",
        ] {
            let result = engine.execute_str(&format!("fleet/* global service.inventory {clause}"));
            assert!(
                matches!(&result, Err(S2Error::Query { .. })),
                "{clause}: {result:?}"
            );
        }
    }

    #[test]
    fn unavailable_peers_do_not_produce_an_empty_success() {
        struct Missing;
        impl crate::FleetProvider for Missing {
            fn supports_wire_query(&self) -> bool {
                true
            }
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(Vec::new())
            }
            fn discover_for_query(
                &self,
                _: &str,
            ) -> Result<(Vec<MachineCard>, Vec<FleetHostFailure>), S2Error> {
                Ok((
                    Vec::new(),
                    vec![FleetHostFailure {
                        host: "missing".into(),
                        kind: FleetFailureKind::TransportError,
                        error: "unreachable".into(),
                    }],
                ))
            }
            fn remote_exec(&self, _: &MachineCard, _: &str) -> Result<S2Response, S2Error> {
                panic!("unavailable peer")
            }
        }
        let engine = S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(Missing));
        for query in ["orderby status take 1", "aggregate count"] {
            let S2Response::FleetResult {
                results,
                failures,
                peer_outcomes,
                aggregation,
                ..
            } = engine
                .execute_str(&format!("fleet/* global service.inventory {query}"))
                .unwrap()
            else {
                panic!("expected fleet failure evidence")
            };
            assert!(results.is_empty() && aggregation.is_none());
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0].host, "missing");
            assert_eq!(peer_outcomes[0].status, FleetPeerStatus::Failed);
        }
    }

    #[test]
    fn global_groups_count_past_default_and_refuse_saturated_inputs_or_union() {
        let path = ResourcePath::PROCESS_INVENTORY;
        let query: WireQuery = serde_json::from_value(serde_json::json!({
            "group_by":["name"], "aggregate":{"count":{"op":"count"}},
            "order_by":[{"field":"name"}], "skip":1000,"take":1
        }))
        .unwrap();
        let shard = |host, range: std::ops::Range<usize>| {
            partial(
                host,
                path,
                range
                    .map(|i| serde_json::json!({"name":format!("p{i:04}"), "count":1}))
                    .collect(),
            )
        };
        let merge = |peers: &mut [FleetHostResponse]| {
            global_aggregation(path, TrustRing::Local, &query, peers, &[])
        };
        let result = merge(&mut [shard("a", 0..1001), shard("b", 1000..1003)]).unwrap();
        assert_eq!(result.total_rows, 1003);
        assert_eq!(result.rows, [serde_json::json!({"name":"p1000","count":2})]);
        for mut peers in [
            vec![shard("a", 0..5000)],
            vec![shard("a", 0..2500), shard("b", 2500..5000)],
        ] {
            assert!(
                matches!(merge(&mut peers),Err(S2Error::Query {message,..}) if message.contains("completeness unknown"))
            );
        }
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
