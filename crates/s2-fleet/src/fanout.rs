use crate::http_client::RequestTimeouts;
use crate::relay::TransportSlot;
use crate::{
    DEFAULT_MDNS_TIMEOUT_MS, KoiBridge, PeerSignals, VerifiedHttpsTransport, http_client, member,
};
use s2_engine::{FleetProvider, S2Error, S2Response};
use s2_spec::{CardTrust, FleetFailureKind, KoiSpaceSummary, MachineCard, ResourceWireQuery};
use serde::Serialize;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

const REMOTE_EXEC_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const REMOTE_EXEC_READ_TIMEOUT: Duration = Duration::from_secs(6);
/// mDNS (`_s2._tcp.local.`) Gear-1 peer discovery + verified Koi HTTPS / ambient HTTP/1.1 Gear-2 execution provider.
#[derive(Clone)]
pub struct MdnsFleetProvider {
    browse_timeout: Duration,
    static_peers: Vec<String>,
    pub(crate) koi: KoiBridge,
    pub(crate) transport: TransportSlot,
    ordinary: RequestTimeouts,
    pub(crate) member_reads: RequestTimeouts,
    security_preview_timeout: Duration,
}

impl fmt::Debug for MdnsFleetProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MdnsFleetProvider")
            .field("browse_timeout", &self.browse_timeout)
            .field("static_peers", &self.static_peers)
            .field("koi", &self.koi)
            .field(
                "has_verified_transport",
                &self.transport.as_transport().is_some(),
            )
            .finish()
    }
}

impl Default for MdnsFleetProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl MdnsFleetProvider {
    /// Constructs a provider reading optional `S2_MDNS_TIMEOUT_MS` (default `500`)
    /// and `S2_PEERS` (comma-separated fallback URLs) environment variables.
    pub fn new() -> Self {
        let timeout_ms = std::env::var("S2_MDNS_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_MDNS_TIMEOUT_MS);

        let static_peers = std::env::var("S2_PEERS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        Self::with_config(Duration::from_millis(timeout_ms), static_peers)
    }

    /// Constructs a provider with an explicit mDNS browse duration and optional static fallback peer URLs.
    pub fn with_config(browse_timeout: Duration, static_peers: Vec<String>) -> Self {
        let koi = KoiBridge::from_env();
        let transport = TransportSlot::from_koi(&koi);
        Self {
            browse_timeout,
            static_peers,
            koi,
            transport,
            ordinary: RequestTimeouts {
                connect_timeout: REMOTE_EXEC_CONNECT_TIMEOUT,
                read_timeout: REMOTE_EXEC_READ_TIMEOUT,
            },
            // A verified read includes Koi setup and may wait on a native
            // inventory scan on a busy peer. Never retry a transmitted call.
            member_reads: RequestTimeouts {
                connect_timeout: Duration::from_secs(8),
                read_timeout: Duration::from_secs(20),
            },
            // The APT and WUA selectors allow 45 seconds. Leave room for framing.
            security_preview_timeout: Duration::from_secs(50),
        }
    }

    /// Overrides the remote execution connect and read timeouts used by `remote_exec` and `remote_wire_query`.
    pub fn with_exec_timeouts(mut self, connect_timeout: Duration, read_timeout: Duration) -> Self {
        self.ordinary = RequestTimeouts {
            connect_timeout,
            read_timeout,
        };
        self.member_reads = self.ordinary;
        self.security_preview_timeout = read_timeout;
        self
    }

    /// Overrides the opportunistic Koi runtime bridge URL (`None` disables Koi probing).
    pub fn with_koi_url(mut self, url: Option<String>) -> Self {
        self.koi = KoiBridge::new(url);
        if !self.transport.is_custom() {
            self.transport = TransportSlot::from_koi(&self.koi);
        }
        self
    }

    /// Injects an explicit [`VerifiedHttpsTransport`] implementation (or `None` to disable verified HTTPS transport).
    pub fn with_verified_transport(
        mut self,
        transport: Option<Arc<dyn VerifiedHttpsTransport>>,
    ) -> Self {
        self.transport = TransportSlot::Custom(transport);
        self
    }

    /// Derives decoupled identity, discovery, transport assurance, endpoint readiness, and host health signals for `peer`.
    pub fn peer_signals(&self, peer: &MachineCard) -> PeerSignals {
        let ctx = self.koi.fetch_space_context();
        PeerSignals::from_card_and_koi(peer, ctx.as_ref())
    }

    /// Returns the configured mDNS browse window.
    pub const fn browse_timeout(&self) -> Duration {
        self.browse_timeout
    }

    /// Returns the configured static fallback peer URLs.
    pub fn static_peers(&self) -> &[String] {
        &self.static_peers
    }
}
#[derive(Serialize)]
pub(crate) struct ExecRequest<'a> {
    cmd: &'a str,
    #[serde(rename = "as", skip_serializing_if = "Option::is_none")]
    format: Option<&'static str>,
}

impl<'a> ExecRequest<'a> {
    pub(crate) fn new(cmd: &'a str) -> Self {
        // Peer requests return typed envelopes. Keep the canonical {"cmd":"card"}
        // request byte-for-byte for the restricted local discovery broker.
        let format = (cmd != "card").then_some("json");
        Self { cmd, format }
    }
}

/// Only an authenticated member result can supersede an ambient alias.
/// Never copy an advertised URL or use endpoint equality as proof of identity.
pub(crate) fn reconcile_cards(cards: &mut std::collections::BTreeMap<String, MachineCard>) {
    let endpoints: std::collections::HashSet<_> = cards
        .values()
        .filter(|c| c.trust == CardTrust::Verified && c.port != 0)
        .filter_map(|c| Some((c.address.parse::<std::net::IpAddr>().ok()?, c.port)))
        .collect();
    cards.retain(|_, c| {
        c.trust == CardTrust::Verified
            || !c
                .address
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| endpoints.contains(&(ip, c.port)))
    });
}

impl FleetProvider for MdnsFleetProvider {
    fn invalidate_local(&self, change: s2_engine::MachineChange) {
        self.koi.invalidate_local(change);
    }

    fn local_fleet_id(&self) -> Option<String> {
        let (host, _) = self.koi.local_member()?;
        let label = host.split('.').nth(1)?;
        Some(label.to_owned())
    }

    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        self.discover_for_query("all").map(|(cards, _)| cards)
    }

    fn discover_for_query(
        &self,
        target: &str,
    ) -> Result<(Vec<MachineCard>, Vec<s2_engine::FleetHostFailure>), S2Error> {
        let view = self.plan_roster(target, true, false)?;
        Ok((view.cards, view.failures))
    }

    fn roster(&self, target: &str, require_cards: bool) -> Result<s2_engine::FleetRoster, S2Error> {
        self.plan_roster(target, require_cards, true)
    }

    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
        let request = crate::trust::classify(cmd);

        // Rule 1: Live remote mutations ALWAYS require verified Koi HTTPS identity + route.
        if request.mutating {
            if peer.trust != CardTrust::Verified {
                return Err(S2Error::Adapter(format!(
                    "refusing remote mutation on `{}`: requires verified Koi HTTPS identity and route (no downgrade to ambient HTTP)",
                    peer.id
                )));
            }
            return self.exec_verified(peer, cmd, true, self.ordinary);
        }

        // Rule 2: Verified peers ALWAYS route through verified Koi HTTPS (never silently downgrade to ambient HTTP).
        if peer.trust == CardTrust::Verified {
            return self.exec_verified(peer, cmd, false, self.limits(request));
        }

        // Rule 3: Ambient/standalone read-only telemetry executes over ambient HTTP cleanly without Koi.
        let host = peer.address.trim();
        if host.is_empty() {
            return Err(S2Error::Adapter(format!(
                "peer `{}` has an empty network address",
                peer.id
            )));
        }

        let port = u16::try_from(peer.port).map_err(|_| {
            S2Error::Adapter(format!(
                "peer `{}` has invalid TCP port {}",
                peer.id, peer.port
            ))
        })?;
        if port == 0 {
            return Err(S2Error::Adapter(format!(
                "peer `{}` has port 0 and cannot be contacted over HTTP",
                peer.id
            )));
        }

        http_client::http_post_json_classified(
            host,
            port,
            "/api/v1/s2",
            &ExecRequest::new(cmd),
            self.ordinary.connect_timeout,
            self.ordinary.read_timeout,
        )
        .map_err(|(kind, message)| S2Error::Peer { kind, message })
    }

    fn supports_wire_query(&self) -> bool {
        true
    }

    fn remote_wire_query(
        &self,
        peer: &MachineCard,
        req: &ResourceWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        // Verified peers ALWAYS route through verified Koi HTTPS (never silently downgrade to ambient HTTP).
        if peer.trust == CardTrust::Verified {
            return self.wire_query_verified(peer, req);
        }

        // Ambient/standalone read-only telemetry executes over ambient HTTP cleanly without Koi.
        let host = peer.address.trim();
        if host.is_empty() {
            return Err((
                FleetFailureKind::Unreachable,
                format!("peer `{}` has an empty network address", peer.id),
            ));
        }

        let port = u16::try_from(peer.port).map_err(|_| {
            (
                FleetFailureKind::Unreachable,
                format!("peer `{}` has invalid TCP port {}", peer.id, peer.port),
            )
        })?;
        if port == 0 {
            return Err((
                FleetFailureKind::Unreachable,
                format!(
                    "peer `{}` has port 0 and cannot be contacted over HTTP",
                    peer.id
                ),
            ));
        }

        http_client::http_post_json_classified(
            host,
            port,
            "/api/v1/s2",
            req,
            self.ordinary.connect_timeout,
            self.ordinary.read_timeout,
        )
    }

    fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
        self.koi.fetch_space_context().map(|ctx| ctx.summary)
    }

    fn koi_explain(&self, target: &str) -> Option<serde_json::Value> {
        self.koi.explain(target)
    }
}

impl MdnsFleetProvider {
    fn plan_roster(
        &self,
        target: &str,
        require_cards: bool,
        for_execution: bool,
    ) -> Result<s2_engine::FleetRoster, S2Error> {
        let all = target.eq_ignore_ascii_case("all") || target == "*";
        let mut cards = self.ordinary_cards();
        let mut failures = Vec::new();
        let context = if for_execution {
            self.koi.discovery_context()?
        } else {
            self.koi.fetch_space_context()
        };
        let mut view = s2_engine::FleetRoster::default();
        if let Some(ctx) = &context {
            if let Some(addr) = ctx.local_endpoint
                && !ctx.roster_stale
                && ctx.verified_set.contains(&ctx.summary.machine_name)
            {
                let alias = cards
                    .iter()
                    .find(|(key, c)| {
                        !ctx.verified_set.contains(*key)
                            && !ctx.expired_or_revoked_set.contains(*key)
                            && c.port == u64::from(addr.port())
                            && c.address.parse().ok() == Some(addr.ip())
                    })
                    .map(|(k, _)| k.clone());
                if let Some(alias) = alias
                    && let Some(mut card) = cards.remove(&alias)
                {
                    card.id = ctx.summary.machine_name.clone();
                    cards.entry(card.id.clone()).or_insert(card);
                }
            }
            cards.retain(|key, card| {
                // An advertisement cannot replace a denied roster identity.
                if ctx.expired_or_revoked_set.contains(key) {
                    if all || key.eq_ignore_ascii_case(target) {
                        failures.push(s2_engine::FleetHostFailure {
                            host: key.clone(),
                            kind: FleetFailureKind::PolicyDenied,
                            error: "Koi membership is stale or unverified".into(),
                        });
                    }
                    return false;
                }
                if ctx.verified_set.contains(key) {
                    card.trust = CardTrust::Verified;
                    card.https_url = ctx.mesh_s2_urls.get(key).cloned().unwrap_or_default();
                } else {
                    card.trust = CardTrust::Ambient;
                    card.https_url.clear();
                }
                true
            });
        }
        // Keep aliases until there is enough evidence to reconcile them.
        // An absent capability card cannot be used to prune a participant.
        let native = matches!(self.transport, TransportSlot::DefaultFromKoi(Some(_)));
        if let Some(ctx) = &context
            && for_execution
            && self.koi.is_local()
        {
            if ctx.inventory_backed {
                let name = &ctx.summary.machine_name;
                if !ctx.roster_stale && ctx.verified_set.contains(name) {
                    view.local_id = Some(name.clone());
                }
                if native && !ctx.roster_stale {
                    for (name, fqdn) in &ctx.callable {
                        if (all || name.eq_ignore_ascii_case(target))
                            && let Some(key) = ctx.verified_identities.get(name)
                        {
                            view.members
                                .insert(name.clone(), self.bind_member(fqdn.clone(), key.clone()));
                        }
                    }
                }
            } else {
                view.local_id = self.local_fleet_id();
            }
        }
        reconcile_cards(&mut cards);
        let need_alias_evidence =
            all && cards.values().any(|card| card.trust == CardTrust::Ambient);
        // Koi may have a current route even when this process received no
        // multicast cards. Fetch missing cards only through member IPC.
        if native && let Some(ctx) = context.filter(|ctx| !ctx.roster_stale) {
            let missing: Vec<_> = ctx
                .mesh_s2_urls
                .iter()
                .filter(|(key, _)| {
                    (all || key.eq_ignore_ascii_case(target))
                        && !key.eq_ignore_ascii_case(&ctx.summary.machine_name)
                        && ctx.verified_set.contains(*key)
                        && !cards.contains_key(*key)
                        && (require_cards
                            || need_alias_evidence
                            || !view.members.contains_key(*key))
                })
                .collect();
            let responses = s2_engine::schedule::indexed_map(
                missing.clone(),
                s2_spec::DEFAULT_FLEET_MAX_CONCURRENCY,
                || false,
                |(key, url)| {
                    let response = member::post(
                        &self.koi,
                        url,
                        br#"{"cmd":"card"}"#,
                        self.member_reads.connect_timeout,
                        self.member_reads.read_timeout,
                    )?;
                    if let S2Response::Card(mut card) = response
                        && !card.id.is_empty()
                    {
                        card.trust = CardTrust::Verified;
                        // The pinned KOI/2 handshake identifies the member even if
                        // its OS hostname differs from the roster name.
                        card.id = (*key).clone();
                        card.https_url = (*url).clone();
                        Ok(card)
                    } else {
                        Err((
                            FleetFailureKind::InvalidResponse,
                            "Koi member card identity mismatch".to_owned(),
                        ))
                    }
                },
            );
            for ((name, _), result) in missing.into_iter().zip(responses) {
                match result.unwrap_or_else(|e| Err((FleetFailureKind::TransportError, e.into()))) {
                    Ok(card) => {
                        cards.insert(name.clone(), card);
                    }
                    Err((kind, error)) => failures.push(s2_engine::FleetHostFailure {
                        host: name.clone(),
                        kind,
                        error,
                    }),
                }
            }
        }
        reconcile_cards(&mut cards);
        for failure in &failures {
            view.members.remove(&failure.host);
        }
        // Map the advertised spelling back to the authoritative identity
        // before the engine consumes the route. Otherwise "Node" (card) and
        // "node" (route) could dispatch the same live action twice.
        for (key, card) in &mut cards {
            if view.members.contains_key(key) || view.local_id.as_ref() == Some(key) {
                card.id.clone_from(key);
            }
        }
        view.cards = cards.into_values().collect();
        view.failures = failures;
        Ok(view)
    }

    fn bind_member(&self, fqdn: String, key: String) -> s2_engine::MemberCall {
        let provider = self.clone();
        Box::new(move |cmd, query| {
            let (body, limits) = match query {
                Some(q) => (serde_json::to_vec(q), provider.member_reads),
                None => (
                    serde_json::to_vec(&ExecRequest::new(cmd)),
                    provider.limits(crate::trust::classify(cmd)),
                ),
            };
            Box::pin(async move {
                let body = body.map_err(|e| (FleetFailureKind::QueryError, e.to_string()))?;
                member::post_pinned(&provider.koi, &fqdn, &key, &body, limits).await
            })
        })
    }

    fn limits(&self, request: crate::trust::RemoteCommand) -> RequestTimeouts {
        if request.mutating {
            return self.ordinary;
        }
        let mut limits = self.member_reads;
        if request.security_preview {
            limits.read_timeout = self.security_preview_timeout;
        }
        limits
    }
}
