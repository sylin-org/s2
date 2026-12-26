use crate::http_client::{self, ParsedPeerUrl};
use s2_engine::S2Error;
use s2_spec::{
    CardHealth, CardTrust, CoverageState, KoiPeerStub, KoiRouteInfo, KoiSpaceSummary, MachineCard,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default local Koi HTTP control-plane URL when `S2_KOI_URL` is unset.
pub const DEFAULT_KOI_URL: &str = "http://127.0.0.1:5641";

const KOI_CONNECT_TIMEOUT: Duration = Duration::from_millis(150);
const KOI_READ_TIMEOUT: Duration = Duration::from_millis(2_500);
const KOI_ROUTE_PREFIX: &str = "s2";
const KOI_OFFER_OWNER: &str = "s2";
const KOI_READINESS_TTL_MS: u64 = 90_000;

/// Transport assurance level for reaching a peer or executing a remote operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportAssurance {
    Local,
    KoiVerified,
    AmbientHttp,
    Unavailable,
}

impl TransportAssurance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::KoiVerified => "koi_verified",
            Self::AmbientHttp => "ambient_http",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for TransportAssurance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Decoupled discovery, identity, transport assurance, endpoint readiness, and host health signals for a peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerSignals {
    pub discovered_address: String,
    pub verified_identity: Option<String>,
    pub https_url: Option<String>,
    pub endpoint_ready: Option<bool>,
    pub host_health: CardHealth,
    pub coverage: CoverageState,
    pub trust_expired: bool,
    pub assurance: TransportAssurance,
}

impl PeerSignals {
    /// Derives decoupled peer signals from a discovered [`MachineCard`] and optional live [`KoiSpaceContext`].
    pub fn from_card_and_koi(card: &MachineCard, koi_ctx: Option<&KoiSpaceContext>) -> Self {
        let addr = card.address.trim();
        let discovered_address = if !addr.is_empty() && card.port > 0 {
            format!("{addr}:{}", card.port)
        } else {
            addr.to_owned()
        };

        let key = card.id.trim().to_ascii_lowercase();
        let trust_expired = koi_ctx.is_some_and(|ctx| {
            ctx.expired_or_revoked_set.contains(&key)
                || (ctx.roster_stale && card.trust == CardTrust::Verified)
        });

        let verified_identity = if trust_expired {
            None
        } else if let Some(ctx) = koi_ctx {
            ctx.verified_identities.get(&key).cloned()
        } else if card.trust == CardTrust::Verified && !card.id.trim().is_empty() {
            Some(card.id.trim().to_owned())
        } else {
            None
        };

        let https_url = if trust_expired {
            None
        } else if let Some(ctx) = koi_ctx {
            if ctx.verified_set.contains(&key) {
                ctx.mesh_s2_urls.get(&key).cloned()
            } else {
                None
            }
        } else {
            let trimmed = card.https_url.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };

        let endpoint_ready = koi_ctx.and_then(|ctx| ctx.endpoint_readiness.get(&key).copied());

        let has_https = https_url
            .as_deref()
            .is_some_and(|u| u.len() > 8 && u[..8].eq_ignore_ascii_case("https://"));

        let assurance = if card.trust == CardTrust::Local {
            TransportAssurance::Local
        } else if trust_expired {
            TransportAssurance::Unavailable
        } else if verified_identity.is_some() && has_https {
            TransportAssurance::KoiVerified
        } else if card.trust == CardTrust::Verified {
            // Verified peer without a valid verified HTTPS route must never silently downgrade.
            TransportAssurance::Unavailable
        } else if !addr.is_empty() && card.port > 0 {
            TransportAssurance::AmbientHttp
        } else {
            TransportAssurance::Unavailable
        };

        Self {
            discovered_address,
            verified_identity,
            https_url,
            endpoint_ready,
            host_health: card.health,
            coverage: card.coverage,
            trust_expired,
            assurance,
        }
    }
}

#[derive(Clone, Debug)]
struct KoiEndpoint {
    raw_url: String,
    parsed: ParsedPeerUrl,
}

/// Opportunistic horizontal Koi space snapshot fetched from a local Koi daemon's warm memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KoiSpaceContext {
    pub summary: KoiSpaceSummary,
    pub verified_set: HashSet<String>,
    pub verified_identities: BTreeMap<String, String>,
    pub expired_or_revoked_set: HashSet<String>,
    /// None if Koi could not supply its HTTPS snapshot. Excludes the local
    /// route, which is inserted separately into mesh_s2_urls.
    pub remote_route_count: Option<usize>,
    pub mesh_s2_urls: BTreeMap<String, String>,
    pub endpoint_readiness: BTreeMap<String, bool>,
    pub roster_stale: bool,
}

/// Pure-HTTP, zero-Koi-crate-dependency client for opportunistic Koi runtime integration.
///
/// Honors STACK-0001 ("works alone, lights up together"): probing uses bounded fast timeouts
/// (`150ms` connect, `600ms` read) so offline loopback probes fail silently in `<2ms`.
#[derive(Clone, Debug)]
pub struct KoiBridge {
    endpoint: Option<KoiEndpoint>,
}

impl KoiBridge {
    /// Constructs a bridge from `S2_KOI_URL` (default `http://127.0.0.1:5641`).
    ///
    /// Returns a disabled bridge when `S2_NO_KOI` is `1` or `true` (case-insensitive).
    pub fn from_env() -> Self {
        if let Ok(raw) = std::env::var("S2_NO_KOI") {
            let lower = raw.trim().to_ascii_lowercase();
            if matches!(lower.as_str(), "1" | "true") {
                return Self::disabled();
            }
        }

        let url = std::env::var("S2_KOI_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_KOI_URL.to_owned());

        Self::new(Some(url))
    }

    /// Constructs a bridge targeting `url` (`None` or blank disables Koi probing).
    pub fn new(url: Option<String>) -> Self {
        let Some(raw) = url else {
            return Self::disabled();
        };
        let normalized = raw.trim().trim_end_matches('/').to_owned();
        if normalized.is_empty() {
            return Self::disabled();
        }
        let Ok(parsed) = http_client::parse_peer_url(&normalized) else {
            return Self::disabled();
        };
        Self {
            endpoint: Some(KoiEndpoint {
                raw_url: normalized,
                parsed,
            }),
        }
    }

    /// Returns a disabled bridge that performs no network I/O.
    pub const fn disabled() -> Self {
        Self { endpoint: None }
    }

    /// Returns the configured Koi base URL if enabled.
    pub fn url(&self) -> Option<&str> {
        self.endpoint.as_ref().map(|e| e.raw_url.as_str())
    }

    /// Returns `true` when this bridge has a valid Koi endpoint configured.
    pub const fn is_enabled(&self) -> bool {
        self.endpoint.is_some()
    }

    /// Queries the local Koi daemon's warm memory for space metadata, signed certmesh roster,
    /// warm `_s2._tcp` mDNS records, local routes, MeshHttps S² URLs, endpoint readiness evidence,
    /// and offer counts.
    ///
    /// Returns `None` immediately when Koi is disabled or unreachable.
    pub fn fetch_space_context(&self) -> Option<KoiSpaceContext> {
        self.fetch_space_context_at(current_unix_ms())
    }

    pub(crate) fn fetch_space_context_at(&self, now_unix_ms: u64) -> Option<KoiSpaceContext> {
        let endpoint = self.endpoint.as_ref()?;
        let status = self.get_status()?;
        let now_unix_secs = now_unix_ms / 1_000;

        let snapshot = self.get_https_info();
        let remote_route_count = snapshot.as_ref().map(|info| {
            info.mesh_routes.iter()
                .filter(|row| row.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX))
                .count()
        });
        let https_info = snapshot.unwrap_or_default();
        let (machines, machines_coverage) = self
            .query_source_with_coverage::<KoiMachineRow>("machines")
            .unwrap_or((Vec::new(), None));
        let mdns_records = self
            .query_source::<KoiMdnsRecordRow>("mdns_records")
            .unwrap_or_default();
        let offers = self.query_source::<KoiOfferRow>("offers").unwrap_or_default();
        let evidence = self
            .query_source::<KoiEvidenceRow>("evidence")
            .unwrap_or_default();

        let roster_stale = machines_coverage
            .as_ref()
            .is_some_and(|cov| !cov.is_available());

        let machine_name = if !https_info.machine_name.trim().is_empty() {
            https_info.machine_name.trim().to_owned()
        } else {
            machines
                .iter()
                .find(|m| m.is_local && !m.name.trim().is_empty())
                .map(|m| m.name.trim().to_owned())
                .unwrap_or_default()
        };
        let machine_name_lower = machine_name.to_ascii_lowercase();
        let suffix = https_info.suffix.trim().to_owned();
        let suffix_lower = suffix.to_ascii_lowercase();

        let local_routes: Vec<KoiRouteInfo> = https_info
            .routes
            .iter()
            .map(|r| KoiRouteInfo {
                prefix: r.prefix.clone(),
                fqdn: r.fqdn.clone(),
                url: r.url.clone(),
                upstream: r.upstream.clone(),
                source: r.source.clone(),
                loopback_only: r.loopback_only,
            })
            .collect();

        let s2_https_url = local_routes
            .iter()
            .find(|r| r.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX) && !r.url.trim().is_empty())
            .map(|r| r.url.trim().to_owned());

        let mut mesh_s2_urls: BTreeMap<String, String> = BTreeMap::new();
        let mut mesh_peer_info: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut expired_or_revoked_set: HashSet<String> = HashSet::new();

        for mr in &https_info.mesh_routes {
            let m_lower = mr.machine.trim().to_ascii_lowercase();
            if m_lower.is_empty() {
                continue;
            }
            if mr.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX) {
                if is_route_expired(mr, now_unix_secs) {
                    expired_or_revoked_set.insert(m_lower.clone());
                    continue;
                }
                if !mr.url.trim().is_empty() {
                    mesh_s2_urls.insert(m_lower.clone(), mr.url.trim().to_owned());
                }
            }

            let entry = mesh_peer_info.entry(m_lower).or_default();
            if entry.0.is_empty() && !mr.address.trim().is_empty() {
                entry.0 = mr.address.trim().to_owned();
            }
            if mr.prefix.eq_ignore_ascii_case("koi") && !mr.url.trim().is_empty() {
                entry.1 = mr.url.trim().to_owned();
            }
        }

        if let Some(ref url) = s2_https_url
            && !machine_name_lower.is_empty()
        {
            mesh_s2_urls.insert(machine_name_lower.clone(), url.clone());
        }

        let mut s2_mdns_instances: HashSet<String> = HashSet::new();
        for rec in &mdns_records {
            if rec
                .service_type
                .trim()
                .to_ascii_lowercase()
                .starts_with("_s2._tcp")
            {
                let inst = rec.instance.trim().to_ascii_lowercase();
                if !inst.is_empty() {
                    s2_mdns_instances.insert(inst);
                }
            }
        }

        let mut local_offers_count = 0_usize;
        let mut local_s2_offer_present = false;
        for offer in &offers {
            if host_matches_local(&offer.host, &machine_name_lower, &suffix_lower) {
                local_offers_count += 1;
                if offer.project.eq_ignore_ascii_case("s2")
                    || offer.owner.eq_ignore_ascii_case("s2")
                    || offer.service_name.eq_ignore_ascii_case("s2")
                {
                    local_s2_offer_present = true;
                }
            }
        }

        let local_s2_present = s2_https_url.is_some()
            || local_s2_offer_present
            || (!machine_name_lower.is_empty() && s2_mdns_instances.contains(&machine_name_lower));

        let mut verified_by_lower: BTreeMap<String, &KoiMachineRow> = BTreeMap::new();
        for m in &machines {
            let trimmed_name = m.name.trim();
            if trimmed_name.is_empty() {
                continue;
            }
            let m_lower = trimmed_name.to_ascii_lowercase();
            if roster_stale || is_machine_trust_invalid(m, now_unix_secs) {
                expired_or_revoked_set.insert(m_lower);
                continue;
            }
            verified_by_lower.entry(m_lower).or_insert(m);
        }

        // Never retain mesh HTTPS URLs or verified status for expired/revoked peers.
        for expired_key in &expired_or_revoked_set {
            verified_by_lower.remove(expired_key);
            mesh_s2_urls.remove(expired_key);
        }

        let mut verified_set: HashSet<String> = HashSet::with_capacity(verified_by_lower.len());
        let mut verified_identities: BTreeMap<String, String> = BTreeMap::new();
        let mut verified_machines: Vec<String> = Vec::with_capacity(verified_by_lower.len());
        let mut uninstrumented_machines: Vec<KoiPeerStub> = Vec::new();

        for (m_lower, row) in &verified_by_lower {
            let display_name = row.name.trim().to_owned();
            let identity = if !row.machine_key_id.trim().is_empty() {
                row.machine_key_id.trim().to_owned()
            } else {
                display_name.clone()
            };
            verified_set.insert(m_lower.clone());
            verified_identities.insert(m_lower.clone(), identity);
            verified_machines.push(display_name.clone());

            let has_s2_mdns = s2_mdns_instances.contains(m_lower);
            let has_s2_mesh_route = mesh_s2_urls.contains_key(m_lower);
            let is_local_instrumented = local_s2_present
                && (row.is_local
                    || (!machine_name_lower.is_empty() && m_lower == &machine_name_lower));

            if !has_s2_mdns && !has_s2_mesh_route && !is_local_instrumented {
                let (mesh_addr, mesh_koi_url) = mesh_peer_info
                    .get(m_lower)
                    .cloned()
                    .unwrap_or_default();
                let address = row
                    .address
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        row.ip
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .map(ToOwned::to_owned)
                    .unwrap_or(mesh_addr);

                uninstrumented_machines.push(KoiPeerStub {
                    name: display_name,
                    address,
                    koi_url: mesh_koi_url,
                });
            }
        }

        // Collect fresh `s2.endpoint` readiness evidence (explicitly excluding expired evidence).
        let mut endpoint_readiness_with_ts: BTreeMap<String, (u64, bool)> = BTreeMap::new();
        for ev in &evidence {
            if !ev.observer.eq_ignore_ascii_case("s2.endpoint")
                || !ev.kind.eq_ignore_ascii_case("http")
            {
                continue;
            }
            if ev.expires_at_ms > 0 && ev.expires_at_ms <= now_unix_ms {
                continue;
            }
            let Some(host_key) = extract_generation_host(&ev.generation) else {
                continue;
            };
            let replace = endpoint_readiness_with_ts
                .get(&host_key)
                .is_none_or(|(prev_ts, _)| ev.observed_at_ms >= *prev_ts);
            if replace {
                endpoint_readiness_with_ts.insert(host_key, (ev.observed_at_ms, ev.ok));
            }
        }
        let endpoint_readiness: BTreeMap<String, bool> = endpoint_readiness_with_ts
            .into_iter()
            .map(|(k, (_, ok))| (k, ok))
            .collect();

        let summary = KoiSpaceSummary {
            connected: true,
            koi_url: endpoint.raw_url.clone(),
            koi_version: status.version,
            space_name: https_info.space_name.trim().to_owned(),
            suffix,
            machine_name,
            s2_https_url,
            verified_machines,
            uninstrumented_machines,
            local_routes,
            local_offers_count,
        };

        Some(KoiSpaceContext {
            summary,
            verified_set,
            verified_identities,
            expired_or_revoked_set,
            remote_route_count,
            mesh_s2_urls,
            endpoint_readiness,
            roster_stale,
        })
    }

    /// Fetches Koi's live Certmesh Web Root CA certificate PEM (`GET /v1/certmesh/web-root`).
    pub fn fetch_web_root_pem(&self) -> Result<String, S2Error> {
        let Some((parsed, full_path)) = self.full_path("/v1/certmesh/web-root") else {
            return Err(S2Error::Adapter("Koi bridge is disabled".to_owned()));
        };
        let bytes = http_client::http_get_bytes(
            &parsed.host,
            parsed.port,
            &full_path,
            KOI_CONNECT_TIMEOUT,
            KOI_READ_TIMEOUT,
        )?;
        let pem = String::from_utf8(bytes).map_err(|e| {
            S2Error::Adapter(format!("Koi certmesh web-root CA is not valid UTF-8: {e}"))
        })?;
        let trimmed = pem.trim();
        if !trimmed.contains("-----BEGIN CERTIFICATE-----")
            || !trimmed.contains("-----END CERTIFICATE-----")
        {
            return Err(S2Error::Adapter(
                "Koi certmesh web-root CA PEM is empty or malformed".to_owned(),
            ));
        }
        Ok(format!("{trimmed}\n"))
    }

    /// Queries `GET /v1/explain/{percent_encoded_target}` on the local Koi daemon.
    pub fn explain(&self, target: &str) -> Option<Value> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return None;
        }
        let encoded = percent_encode_path_segment(trimmed);
        self.get_json(&format!("/v1/explain/{encoded}")).ok()
    }

    fn get_status(&self) -> Option<KoiStatusResponse> {
        self.get_json("/v1/status").ok()
    }

    /// Viewer credentials may only be used with the local operator API.
    fn viewer_get<T: DeserializeOwned>(&self, path: &str) -> Option<T> {
        let endpoint = &self.endpoint.as_ref()?.parsed;
        if !endpoint.base_path.is_empty()
            || !endpoint
                .host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        {
            return None;
        }
        self.get_json(path).ok()
    }

    pub(crate) fn viewer_status(&self, id: Option<&str>) -> Option<crate::viewer::Status> {
        match id {
            Some(id) => self.viewer_get(&format!("/v1/protected-routes/viewers/{id}")),
            None => self.viewer_get("/v1/protected-routes/status"),
        }
    }

    pub(crate) fn viewer_inventory(&self) -> Option<crate::viewer::Inventory> {
        self.viewer_get("/v1/protected-routes/viewers")
    }

    // A full machines query defaults to the first 64 rows. Filter before
    // limiting so a pin anywhere in the signed roster can be verified.
    pub(crate) fn viewer_member(&self, target: &str, pin: &str) -> bool {
        let request = serde_json::json!({
            "source":"machines",
            "query":{"filter":{"field":"machine_key_id","op":"eq","value":pin},"take":2}
        });
        let Ok(answer): Result<KoiQueryResponse<KoiMachineRow>, _> =
            self.post_json("/v1/query", &request)
        else {
            return false;
        };
        let [member] = answer.value.as_slice() else {
            return false;
        };
        answer.coverage.is_some_and(|c| c.state == "available")
            && member.machine_key_id == pin
            && member.name.eq_ignore_ascii_case(target)
            && !member.is_local
            && !is_machine_trust_invalid(member, current_unix_ms() / 1_000)
    }

    pub(crate) fn viewer_labels(&self) -> Option<(String, String)> {
        let info: KoiHttpsInfoResponse = self.viewer_get("/v1/certmesh/https-info")?;
        Some((
            info.machine_name.to_ascii_lowercase(),
            info.suffix.to_ascii_lowercase(),
        ))
    }

    /// Resolve the target of a privileged Koi handoff from local, live membership.
    /// The HTTP snapshot is a consistency check, never a caller identity proof.
    pub fn local_member(&self) -> Option<(String, String)> {
        let info: KoiHttpsInfoResponse = self.viewer_get("/v1/certmesh/https-info")?;
        if !info.active {
            return None;
        }
        let answer: KoiQueryResponse<KoiMachineRow> = self.post_json("/v1/query", &serde_json::json!({
            "source":"machines", "output":"rows",
            "query":{"filter":{"field":"is_local","op":"eq","value":true},"take":2}
        })).ok()?;
        let [local] = answer.value.as_slice() else { return None; };
        if !answer.coverage.is_some_and(|c| c.state == "available")
            || !local.is_local || local.state != "member"
            || !crate::viewer::hex(&local.machine_key_id, 64)
            || is_machine_trust_invalid(local, current_unix_ms() / 1000)
        {
            return None;
        }
        let fqdn = crate::member::authority(&local.name, &info.suffix)?;
        if fqdn != crate::member::authority(&info.machine_name, &info.suffix)? {
            return None;
        }
        Some((fqdn, local.machine_key_id.clone()))
    }

    pub(crate) fn lan_snapshot(&self) -> Option<serde_json::Value> {
        self.get_json("/v1/certmesh/https-info").ok()
    }

    fn get_https_info(&self) -> Option<KoiHttpsInfoResponse> {
        self.get_json("/v1/certmesh/https-info").ok()
    }

    fn query_source<T: DeserializeOwned>(&self, source: &str) -> Option<Vec<T>> {
        self.query_source_with_coverage(source).map(|(rows, _)| rows)
    }

    fn query_source_with_coverage<T: DeserializeOwned>(
        &self,
        source: &str,
    ) -> Option<(Vec<T>, Option<KoiQueryCoverage>)> {
        let resp: KoiQueryResponse<T> = self
            .post_json("/v1/query", &KoiQueryRequest { source })
            .ok()?;
        Some((resp.value, resp.coverage))
    }

    fn full_path(&self, path: &str) -> Option<(&ParsedPeerUrl, String)> {
        let endpoint = self.endpoint.as_ref()?;
        let normalized = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        let full = if endpoint.parsed.base_path.is_empty() {
            normalized
        } else {
            format!("{}{normalized}", endpoint.parsed.base_path)
        };
        Some((&endpoint.parsed, full))
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, S2Error> {
        let Some((parsed, full_path)) = self.full_path(path) else {
            return Err(S2Error::Adapter("Koi bridge is disabled".to_owned()));
        };
        http_client::http_get_json(
            &parsed.host,
            parsed.port,
            &full_path,
            KOI_CONNECT_TIMEOUT,
            KOI_READ_TIMEOUT,
        )
    }

    fn post_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
    ) -> Result<Resp, S2Error> {
        let Some((parsed, full_path)) = self.full_path(path) else {
            return Err(S2Error::Adapter("Koi bridge is disabled".to_owned()));
        };
        http_client::http_post_json(
            &parsed.host,
            parsed.port,
            &full_path,
            body,
            KOI_CONNECT_TIMEOUT,
            KOI_READ_TIMEOUT,
        )
    }

    fn put_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
    ) -> Result<Resp, S2Error> {
        let Some((parsed, full_path)) = self.full_path(path) else {
            return Err(S2Error::Adapter("Koi bridge is disabled".to_owned()));
        };
        http_client::http_put_json(
            &parsed.host,
            parsed.port,
            &full_path,
            body,
            KOI_CONNECT_TIMEOUT,
            KOI_READ_TIMEOUT,
        )
    }

    fn delete(&self, path: &str) -> Result<http_client::HttpResponse, S2Error> {
        let Some((parsed, full_path)) = self.full_path(path) else {
            return Err(S2Error::Adapter("Koi bridge is disabled".to_owned()));
        };
        http_client::http_delete(
            &parsed.host,
            parsed.port,
            &full_path,
            KOI_CONNECT_TIMEOUT,
            KOI_READ_TIMEOUT,
        )
    }
}

/// Opportunistic lifecycle registrar for `s2 serve` against a local Koi daemon.
///
/// Registers the `s2` MeshHttps reverse-proxy route, `s2-web` + `s2-mcp` service offers,
/// and periodic `s2.doctor` readiness evidence. Dropping or calling [`KoiRegistrar::shutdown`]
/// cleans up the route and session offers exactly once.
pub struct KoiRegistrar {
    bridge: KoiBridge,
    host: String,
    port: u16,
    space_name: String,
    s2_https_url: Option<String>,
    route_registered: bool,
    published_instance: Option<String>,
    shut_down: AtomicBool,
}

impl KoiRegistrar {
    /// Opportunistically registers S² with a local Koi daemon.
    ///
    /// Uses [`KoiBridge::from_env`] when `koi_url` is `None`. Returns `None` silently if Koi
    /// is disabled or unreachable.
    pub fn register(
        koi_url: Option<&str>,
        card: &MachineCard,
        operator_port: u16,
        port: u16,
    ) -> Option<Self> {
        let bridge = match koi_url {
            Some(url) => KoiBridge::new(Some(url.to_owned())),
            None => KoiBridge::from_env(),
        };
        let mut registrar = Self::pending(bridge, operator_port, port)?;
        registrar.refresh(card, None).ok()?;
        Some(registrar)
    }

    /// Keep the LAN-classified listener alive even when Koi starts after S².
    /// No requests or cleanup are issued until registration is attempted.
    pub fn pending(bridge: KoiBridge, operator_port: u16, port: u16) -> Option<Self> {
        if !bridge.is_enabled() || port == 0 || port == operator_port {
            return None;
        }
        Some(Self {
            bridge,
            host: String::new(),
            port,
            space_name: String::new(),
            s2_https_url: None,
            route_registered: false,
            published_instance: None,
            shut_down: AtomicBool::new(false),
        })
    }

    /// Reconcile both session offers before refreshing readiness. Return true
    /// only when an offer replacement was acknowledged. The lifecycle event
    /// is a wakeup, never authority to publish to a different Koi instance.
    pub fn refresh(
        &mut self,
        card: &MachineCard,
        ready_instance: Option<&str>,
    ) -> Result<bool, S2Error> {
        if self.shut_down.load(Ordering::Acquire) {
            return Ok(false);
        }
        let status = self
            .bridge
            .get_status()
            .ok_or_else(|| S2Error::Adapter("Koi status unavailable".into()))?;
        if ready_instance.is_some_and(|id| id.is_empty() || id != status.instance_id) {
            return Err(S2Error::Adapter(
                "Koi changed during lifecycle handshake".into(),
            ));
        }
        let port = self.port;
        let upstream = format!("127.0.0.1:{port}");
        // Koi persists operator mappings. Reconnecting must never overwrite
        // an operator edit or point the route at the Local console.
        let initial_route = if !self.route_registered {
            let req = KoiRoutePutRequest {
                prefix: KOI_ROUTE_PREFIX,
                upstream: upstream.clone(),
                path: "",
                loopback_only: false,
            };
            let row = self.bridge.put_json::<_, Value>("/v1/routes", &req)?;
            self.route_registered = true;
            extract_route_url(Some(&row))
        } else {
            None
        };
        let info = self
            .bridge
            .get_https_info()
            .ok_or_else(|| S2Error::Adapter("Koi HTTPS state unavailable".into()))?;
        if self.host.is_empty() {
            self.host = [card.id.as_str(), &info.machine_name, "localhost"]
                .into_iter()
                .map(str::trim)
                .find(|s| !s.is_empty())
                .unwrap_or("localhost")
                .to_ascii_lowercase();
        }
        self.space_name = info.space_name.trim().to_owned();
        let route = info
            .routes
            .iter()
            .find(|r| r.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX));
        if route.is_some_and(|r| r.upstream != upstream) {
            return Err(S2Error::Adapter(
                "Koi route belongs to another listener".into(),
            ));
        }
        let url = if !info.active {
            None
        } else {
            match route {
                Some(row) if !row.loopback_only => Some(row.url.trim().to_owned()),
                Some(_) => None,
                None => initial_route,
            }
            .filter(|s| s.starts_with("https://") && !s.contains(['<', '>']))
        };
        // Without an instance ID, periodic owner replacement is the only
        // reliable way to recover a restart between two successful probes.
        let replace = ready_instance.is_some()
            || status.instance_id.is_empty()
            || self.published_instance.as_deref() != Some(status.instance_id.as_str())
            || self.s2_https_url != url;
        if replace {
            self.published_instance = None;
            self.publish(url.as_deref())?;
            // A restart can race the PUT. Confirm the same instance accepted
            // the pair before reporting readiness.
            if !self
                .bridge
                .get_status()
                .is_some_and(|live| live.instance_id == status.instance_id)
            {
                return Err(S2Error::Adapter(
                    "Koi changed during offer replacement".into(),
                ));
            }
            self.s2_https_url = url;
            self.published_instance = Some(status.instance_id);
        }
        self.report_health(card)?;
        Ok(replace)
    }

    fn publish(&self, url: Option<&str>) -> Result<(), S2Error> {
        let host = &self.host;
        let port = self.port;
        let generation = format!("{host}:{port}");
        let web_project = url
            .map(str::to_owned)
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let mcp_project = format!("{}/mcp", web_project.trim_end_matches('/'));
        let exposure = if url.is_some() {
            "mesh_https"
        } else {
            "local_only"
        };

        let offers_req = KoiOffersPutRequest {
            owner: KOI_OFFER_OWNER,
            offers: vec![
                build_offer_spec(
                    "s2-web",
                    "s2",
                    "_http._tcp",
                    host,
                    port,
                    &generation,
                    &web_project,
                    exposure,
                ),
                build_offer_spec(
                    "s2-mcp",
                    "s2-mcp",
                    "_mcp._tcp",
                    host,
                    port,
                    &generation,
                    &mcp_project,
                    exposure,
                ),
            ],
        };
        self.bridge
            .put_json::<_, Value>("/v1/offers", &offers_req)?;
        Ok(())
    }

    /// Returns the MeshHttps URL published for S² (e.g. `https://s2.<machine>.<suffix>`), if any.
    pub fn s2_https_url(&self) -> Option<&str> {
        self.s2_https_url.as_deref()
    }

    /// Returns the Koi space name reported by certmesh (may be empty if certmesh is inactive).
    pub fn space_name(&self) -> &str {
        &self.space_name
    }

    /// Report the shared HTTP listener’s readiness for both web and MCP.
    ///
    /// Posts `observer: "s2.endpoint", kind: "http"` evidence to `/v1/evidence/readiness`.
    pub fn update_endpoint_readiness(&self, ready: bool, detail: &str) {
        if self.shut_down.load(Ordering::Acquire) || self.published_instance.is_none() {
            return;
        }
        let _ = self.post_endpoint_readiness(ready, detail);
    }

    fn post_endpoint_readiness(&self, ready: bool, detail: &str) -> Result<(), S2Error> {
        for stable_id in ["s2-web", "s2-mcp"] {
            let req = KoiReadinessEvidenceRequest {
                endpoint_id: format!("ep:s2:{stable_id}:127.0.0.1:{}", self.port),
                generation: format!("{}:{}", self.host, self.port),
                observer: "s2.endpoint",
                kind: "http",
                ok: ready,
                detail: detail.to_owned(),
                ttl_ms: KOI_READINESS_TTL_MS,
            };
            self.bridge
                .post_json::<_, Value>("/v1/evidence/readiness", &req)?;
        }
        Ok(())
    }

    /// Periodic health refresh also detects a missed lifecycle event.
    pub fn update_health(&mut self, card: &MachineCard) {
        let _ = self.refresh(card, None);
    }

    fn report_health(&self, card: &MachineCard) -> Result<(), S2Error> {
        let endpoint_detail = format!(
            "{} s2 endpoint ready (mode={}, health={}, coverage={}, anomalies={})",
            card.id,
            card.mode.as_str(),
            card.health.as_str(),
            card.coverage.as_str(),
            card.anomalies
        );
        self.post_endpoint_readiness(true, &endpoint_detail)?;

        let doctor_ok = card.health == CardHealth::Ok && card.coverage.is_complete();
        let doctor_detail = if doctor_ok {
            format!(
                "{} ok (0 anomalies, coverage={}, mode={})",
                card.id,
                card.coverage.as_str(),
                card.mode.as_str()
            )
        } else {
            match card.health {
                CardHealth::Attention => format!(
                    "{} attention ({} anomalies, coverage={}, mode={})",
                    card.id,
                    card.anomalies,
                    card.coverage.as_str(),
                    card.mode.as_str()
                ),
                CardHealth::Indeterminate | CardHealth::Ok => format!(
                    "{} indeterminate ({} anomalies, coverage={}, mode={})",
                    card.id,
                    card.anomalies,
                    card.coverage.as_str(),
                    card.mode.as_str()
                ),
            }
        };
        let doctor_req = KoiReadinessEvidenceRequest {
            endpoint_id: format!("ep:s2:s2-web:127.0.0.1:{}", self.port),
            generation: format!("{}:{}", self.host, self.port),
            observer: "s2.doctor",
            kind: "doctor",
            ok: doctor_ok,
            detail: doctor_detail,
            ttl_ms: KOI_READINESS_TTL_MS,
        };
        self.bridge
            .post_json::<_, Value>("/v1/evidence/readiness", &doctor_req)?;
        Ok(())
    }

    /// Marks the S² endpoint unavailable, removes the `s2` route, and clears session offers on Koi
    /// (idempotent; also invoked on `Drop`).
    pub fn shutdown(&self) {
        if self.shut_down.swap(true, Ordering::AcqRel) || !self.route_registered {
            return;
        }
        let Some(info) = self.bridge.get_https_info() else {
            return;
        };
        if info.routes.iter().any(|r| {
            r.prefix == KOI_ROUTE_PREFIX && r.upstream != format!("127.0.0.1:{}", self.port)
        }) {
            return;
        }
        let _ = self
            .post_endpoint_readiness(false, &format!("{} s2 endpoint shutting down", self.host));
        let _ = self
            .bridge
            .delete(&format!("/v1/routes/{KOI_ROUTE_PREFIX}"));
        let empty_offers = KoiOffersPutRequest {
            owner: KOI_OFFER_OWNER,
            offers: Vec::new(),
        };
        let _ = self
            .bridge
            .put_json::<_, Value>("/v1/offers", &empty_offers);
    }
}

impl Drop for KoiRegistrar {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ============================================================================
// Wire DTOs matching Koi `/v1/*` HTTP API shapes
// ============================================================================

#[derive(Deserialize, Default)]
struct KoiStatusResponse {
    #[serde(default)]
    instance_id: String,
    #[serde(default)]
    version: String,
}

// Koi reports JSON null before its HTTPS coordinator has a space.
fn optional_label<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize, Default)]
struct KoiHttpsInfoResponse {
    #[serde(default)]
    active: bool,
    #[serde(default, deserialize_with = "optional_label")]
    space_name: String,
    #[serde(default, deserialize_with = "optional_label")]
    suffix: String,
    #[serde(default, deserialize_with = "optional_label")]
    machine_name: String,
    #[serde(default)]
    routes: Vec<KoiHttpsRouteRow>,
    #[serde(default)]
    mesh_routes: Vec<KoiMeshRouteRow>,
}

#[derive(Deserialize, Default)]
struct KoiHttpsRouteRow {
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    fqdn: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    upstream: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    loopback_only: bool,
}

#[derive(Deserialize, Default)]
struct KoiMeshRouteRow {
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    machine: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    expired: bool,
    #[serde(default)]
    expires_at: Option<Value>,
}

#[derive(Serialize)]
struct KoiQueryRequest<'a> {
    source: &'a str,
}

#[derive(Deserialize, Default)]
struct KoiQueryCoverage {
    #[serde(default)]
    state: String,
}

impl KoiQueryCoverage {
    fn is_available(&self) -> bool {
        self.state.trim().is_empty() || self.state.trim().eq_ignore_ascii_case("available")
    }
}

#[derive(Deserialize)]
struct KoiQueryResponse<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(default)]
    coverage: Option<KoiQueryCoverage>,
}

#[derive(Deserialize, Default)]
struct KoiMachineRow {
    #[serde(default)]
    machine_key_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    is_local: bool,
    #[serde(default)]
    state: String,
    #[serde(default)]
    web_root_status: String,
    #[serde(default)]
    expired: bool,
    #[serde(default)]
    expires_at: Option<Value>,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    ip: Option<String>,
}

#[derive(Deserialize, Default)]
struct KoiEvidenceRow {
    #[serde(default)]
    generation: String,
    #[serde(default)]
    observer: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    observed_at_ms: u64,
    #[serde(default)]
    expires_at_ms: u64,
}

#[derive(Deserialize, Default)]
struct KoiMdnsRecordRow {
    #[serde(default)]
    instance: String,
    #[serde(default)]
    service_type: String,
}

#[derive(Deserialize, Default)]
struct KoiOfferRow {
    #[serde(default)]
    host: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    project: String,
    #[serde(default)]
    service_name: String,
}

#[derive(Serialize)]
struct KoiRoutePutRequest<'a> {
    prefix: &'a str,
    upstream: String,
    path: &'a str,
    loopback_only: bool,
}

#[derive(Serialize)]
struct KoiOfferReadiness<'a> {
    mode: &'a str,
}

#[derive(Serialize)]
struct KoiOfferSpec<'a> {
    stable_id: &'a str,
    generation: &'a str,
    service_name: &'a str,
    kind: &'a str,
    host: &'a str,
    address: &'a str,
    port: u16,
    locality: &'a str,
    network_scope: &'a str,
    scheme: &'a str,
    project: &'a str,
    exposure: &'a str,
    lifetime: &'a str,
    readiness: KoiOfferReadiness<'a>,
    origin: &'a str,
}

#[derive(Serialize)]
struct KoiOffersPutRequest<'a> {
    owner: &'a str,
    offers: Vec<KoiOfferSpec<'a>>,
}

#[derive(Serialize)]
struct KoiReadinessEvidenceRequest<'a> {
    endpoint_id: String,
    generation: String,
    observer: &'a str,
    kind: &'a str,
    ok: bool,
    detail: String,
    ttl_ms: u64,
}

#[allow(clippy::too_many_arguments)]
fn build_offer_spec<'a>(
    stable_id: &'a str,
    service_name: &'a str,
    kind: &'a str,
    host: &'a str,
    port: u16,
    generation: &'a str,
    project: &'a str,
    exposure: &'a str,
) -> KoiOfferSpec<'a> {
    KoiOfferSpec {
        stable_id,
        generation,
        service_name,
        kind,
        host,
        address: "127.0.0.1",
        port,
        locality: "loopback",
        network_scope: "loopback",
        scheme: "http",
        project,
        exposure,
        lifetime: "session",
        readiness: KoiOfferReadiness { mode: "reported" },
        origin: "app",
    }
}

fn extract_route_url(resp: Option<&Value>) -> Option<String> {
    let val = resp?;
    val.get("url")
        .and_then(Value::as_str)
        .or_else(|| val.pointer("/route/url").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn host_matches_local(offer_host: &str, machine_name_lower: &str, suffix_lower: &str) -> bool {
    if machine_name_lower.is_empty() {
        return true;
    }
    let normalized = offer_host.trim().trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty()
        || normalized == "localhost"
        || normalized == "127.0.0.1"
        || normalized == "::1"
        || normalized == machine_name_lower
    {
        return true;
    }
    if let Some(stem) = normalized.strip_suffix(".local")
        && stem == machine_name_lower
    {
        return true;
    }
    if !suffix_lower.is_empty() {
        let dot_suffix = format!(".{suffix_lower}");
        if let Some(stem) = normalized.strip_suffix(&dot_suffix)
            && stem == machine_name_lower
        {
            return true;
        }
    }
    false
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn is_machine_trust_invalid(row: &KoiMachineRow, now_unix_secs: u64) -> bool {
    if row.expired {
        return true;
    }
    let state = row.state.trim().to_ascii_lowercase();
    if matches!(
        state.as_str(),
        "revoked" | "removed" | "expired" | "suspended" | "untrusted" | "denied"
    ) {
        return true;
    }
    let web_root = row.web_root_status.trim().to_ascii_lowercase();
    if matches!(web_root.as_str(), "revoked" | "expired") {
        return true;
    }
    if let Some(ref exp_val) = row.expires_at
        && let Some(exp_secs) = parse_expiry_unix_secs(exp_val)
        && exp_secs <= now_unix_secs
    {
        return true;
    }
    false
}

fn is_route_expired(route: &KoiMeshRouteRow, now_unix_secs: u64) -> bool {
    if route.expired {
        return true;
    }
    let state = route.state.trim().to_ascii_lowercase();
    if matches!(state.as_str(), "revoked" | "removed" | "expired" | "stale") {
        return true;
    }
    if let Some(ref exp_val) = route.expires_at
        && let Some(exp_secs) = parse_expiry_unix_secs(exp_val)
        && exp_secs <= now_unix_secs
    {
        return true;
    }
    false
}

fn extract_generation_host(generation: &str) -> Option<String> {
    let trimmed = generation.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = match trimmed.rsplit_once(':') {
        Some((h, port)) if !h.trim().is_empty() && port.trim().parse::<u16>().is_ok() => h.trim(),
        _ => trimmed,
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

fn parse_expiry_unix_secs(val: &Value) -> Option<u64> {
    if let Some(n) = val.as_u64() {
        return Some(normalize_epoch_secs(n));
    }
    if let Some(n) = val.as_i64() {
        return if n <= 0 {
            Some(0)
        } else {
            Some(normalize_epoch_secs(n as u64))
        };
    }
    let s = val.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<u64>() {
        return Some(normalize_epoch_secs(n));
    }
    parse_rfc3339_utc_secs(s)
}

fn normalize_epoch_secs(raw: u64) -> u64 {
    if raw >= 1_000_000_000_000 {
        raw / 1_000
    } else {
        raw
    }
}

fn parse_rfc3339_utc_secs(input: &str) -> Option<u64> {
    let (date_part, time_tz) = input.split_once('T').or_else(|| input.split_once('t'))?;
    let mut date_iter = date_part.split('-');
    let year: i64 = date_iter.next()?.parse().ok()?;
    let month: u32 = date_iter.next()?.parse().ok()?;
    let day: u32 = date_iter.next()?.parse().ok()?;
    if date_iter.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let (time_part, offset_secs): (&str, i64) =
        if let Some(stripped) = time_tz.strip_suffix('Z').or_else(|| time_tz.strip_suffix('z')) {
            (stripped, 0)
        } else if let Some(pos) = time_tz.rfind(['+', '-']) {
            let sign = if time_tz.as_bytes()[pos] == b'-' { -1 } else { 1 };
            let (hh, mm) = time_tz[pos + 1..].split_once(':')?;
            let oh: i64 = hh.parse().ok()?;
            let om: i64 = mm.parse().ok()?;
            (&time_tz[..pos], sign * (oh * 3600 + om * 60))
        } else {
            (time_tz, 0)
        };

    let core_time = time_part.split('.').next()?;
    let mut time_iter = core_time.split(':');
    let hour: i64 = time_iter.next()?.parse().ok()?;
    let min: i64 = time_iter.next()?.parse().ok()?;
    let sec: i64 = time_iter.next()?.parse().ok()?;
    if time_iter.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let total = days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs;
    if total < 0 {
        Some(0)
    } else {
        Some(total as u64)
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn percent_encode_path_segment(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let is_unreserved = byte.is_ascii_alphanumeric()
            || matches!(*byte, b'-' | b'.' | b'_' | b'~');
        if is_unreserved {
            out.push(*byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MdnsFleetProvider;
    use s2_engine::{FleetProvider, S2Response};
    use s2_spec::{CardMode, CardTrust};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[derive(Clone, Debug)]
    struct RecordedRequest {
        method: String,
        path: String,
        body: String,
    }

    struct MockKoiServer {
        url: String,
        recorded: Arc<Mutex<Vec<RecordedRequest>>>,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockKoiServer {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(&RecordedRequest) -> (u16, String) + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock koi server");
            let port = listener.local_addr().expect("mock koi addr").port();
            listener
                .set_nonblocking(true)
                .expect("set nonblocking listener");

            let recorded = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let rec_clone = Arc::clone(&recorded);
            let stop_clone = Arc::clone(&stop);

            let handle = thread::spawn(move || {
                while !stop_clone.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let req = parse_http_request(&mut stream);
                            if req.method.is_empty() {
                                continue;
                            }
                            let (status, body) = handler(&req);
                            rec_clone.lock().expect("lock recorded").push(req);

                            let reason = match status {
                                200 => "OK",
                                204 => "No Content",
                                404 => "Not Found",
                                _ => "Status",
                            };
                            let raw = if status == 204 {
                                format!("HTTP/1.1 204 {reason}\r\nConnection: close\r\n\r\n")
                                    .into_bytes()
                            } else {
                                let mut out = format!(
                                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                )
                                .into_bytes();
                                out.extend_from_slice(body.as_bytes());
                                out
                            };
                            let _ = stream.write_all(&raw);
                            let _ = stream.flush();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                url: format!("http://127.0.0.1:{port}"),
                recorded,
                stop,
                handle: Some(handle),
            }
        }

        fn requests(&self) -> Vec<RecordedRequest> {
            self.recorded.lock().expect("lock recorded").clone()
        }
    }

    impl Drop for MockKoiServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn parse_http_request(stream: &mut TcpStream) -> RecordedRequest {
        let mut buf = Vec::new();
        let mut scratch = [0_u8; 1024];
        let mut expected_total = None;
        loop {
            match stream.read(&mut scratch) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&scratch[..n]);
                    if expected_total.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let body_start = pos + 4;
                        let headers = String::from_utf8_lossy(&buf[..body_start]);
                        let cl = headers
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        expected_total = Some(body_start + cl);
                    }
                    if let Some(total) = expected_total
                        && buf.len() >= total
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }

        let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            return RecordedRequest {
                method: String::new(),
                path: String::new(),
                body: String::new(),
            };
        };
        let header_str = String::from_utf8_lossy(&buf[..pos]);
        let request_line = header_str.lines().next().unwrap_or_default();
        let mut parts = request_line.split_ascii_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let path = parts.next().unwrap_or_default().to_owned();
        let body = String::from_utf8_lossy(&buf[pos + 4..]).into_owned();
        RecordedRequest { method, path, body }
    }

    fn sample_card(id: &str, anomalies: u64) -> MachineCard {
        MachineCard {
            id: id.to_owned(),
            address: "127.0.0.1".to_owned(),
            port: 7722,
            os: "windows".to_owned(),
            distro: "Windows 11 Pro".to_owned(),
            arch: "x86_64".to_owned(),
            init: "scm".to_owned(),
            mode: CardMode::Ro,
            cpu_brand: "AMD Ryzen 9 7950X".to_owned(),
            cpu_cores: 16,
            cpu_threads: 32,
            dram_mb: 65_536,
            gpu: "NVIDIA GeForce RTX 4090".to_owned(),
            vram_mb: 24_576,
            storage_gb: 2048,
            storage_buses: vec!["nvme".into()],
            caps: vec!["dxgi_vram".into(), "win32_scm".into()],
            health: if anomalies == 0 {
                CardHealth::Ok
            } else {
                CardHealth::Attention
            },
            anomalies,
            coverage: s2_spec::CoverageState::Available,
            trust: CardTrust::Ambient,
            https_url: String::new(),
        }
    }

    #[test]
    fn pinned_lookup_filters_before_limiting_and_checks_coverage_and_identity() {
        let server = MockKoiServer::start(|req| {
            let q: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(q["source"], "machines");
            assert_eq!(q["query"]["filter"]["field"], "machine_key_id");
            assert_eq!(q["query"]["filter"]["op"], "eq");
            assert_eq!(q["query"]["take"], 2);
            let key = q["query"]["filter"]["value"].as_str().unwrap();
            let row = serde_json::json!({"name":"node", "machine_key_id":key, "expired":key=="expired"});
            let rows = if key == "duplicate" {
                vec![row.clone(), row]
            } else {
                vec![row]
            };
            let state = if key == "stale" { "stale" } else { "available" };
            (200, serde_json::json!({"value":rows, "coverage":{"state":state}}).to_string())
        });
        let bridge = KoiBridge::new(Some(server.url.clone()));
        assert!(bridge.viewer_member("node", "member"));
        assert!(!bridge.viewer_member("wrong", "member"));
        for key in ["stale", "expired", "duplicate"] {
            assert!(!bridge.viewer_member("node", key));
        }
    }

    #[test]
    fn koi_bridge_fetch_space_context_and_explain() {
        let server = MockKoiServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (
                200,
                r#"{"version":"0.1.0-dev.0","api_version":"v1","revision":779,"counts":{"offers":49,"machines":3}}"#
                    .to_owned(),
            ),
            ("GET", "/v1/certmesh/https-info") => (
                200,
                r#"{
                    "active": true,
                    "space_name": "home",
                    "suffix": "internal",
                    "machine_name": "LEO-DESKTOP-01",
                    "routes": [
                        {
                            "prefix": "koi",
                            "fqdn": "koi.leo-desktop-01.internal",
                            "url": "https://koi.leo-desktop-01.internal",
                            "upstream": "127.0.0.1:5641",
                            "source": "builtin",
                            "loopback_only": false
                        },
                        {
                            "prefix": "s2",
                            "fqdn": "s2.leo-desktop-01.internal",
                            "url": "https://s2.leo-desktop-01.internal",
                            "upstream": "127.0.0.1:7722",
                            "source": "api",
                            "loopback_only": false
                        }
                    ],
                    "mesh_routes": [
                        {
                            "prefix": "koi",
                            "machine": "stone-coral-prairie",
                            "fqdn": "koi.stone-coral-prairie.internal",
                            "url": "https://koi.stone-coral-prairie.internal",
                            "address": "192.168.1.242",
                            "port": 443
                        },
                        {
                            "prefix": "s2",
                            "machine": "gpu-rig-02",
                            "fqdn": "s2.gpu-rig-02.internal",
                            "url": "https://s2.gpu-rig-02.internal",
                            "address": "192.168.1.180",
                            "port": 443
                        }
                    ]
                }"#
                .to_owned(),
            ),
            ("POST", "/v1/query") => {
                let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
                match parsed.get("source").and_then(Value::as_str) {
                    Some("machines") => (
                        200,
                        r#"{"value":[
                            {"name":"LEO-DESKTOP-01","is_local":true,"state":"member","web_root_status":"ready"},
                            {"name":"gpu-rig-02","is_local":false,"state":"member"},
                            {"name":"stone-coral-prairie","is_local":false,"state":"member"}
                        ]}"#
                        .to_owned(),
                    ),
                    Some("mdns_records") => (
                        200,
                        r#"{"value":[
                            {"instance":"gpu-rig-02","service_type":"_s2._tcp.local","address":"192.168.1.180","port":7722},
                            {"instance":"other-svc","service_type":"_http._tcp.local","address":"192.168.1.99","port":8080}
                        ]}"#
                        .to_owned(),
                    ),
                    Some("offers") => (
                        200,
                        r#"{"value":[
                            {"host":"leo-desktop-01","kind":"_http._tcp","project":"s2","service_name":"s2"},
                            {"host":"leo-desktop-01","kind":"_mcp._tcp","project":"s2","service_name":"s2-mcp"},
                            {"host":"stone-coral-prairie","kind":"_http._tcp","project":"koi","service_name":"koi"}
                        ]}"#
                        .to_owned(),
                    ),
                    _ => (404, r#"{"error":"unknown source"}"#.to_owned()),
                }
            }
            ("GET", p) if p.starts_with("/v1/explain/") => (
                200,
                format!(
                    r#"{{"target":"{}","found":true,"verdict":"healthy","steps":[{{"layer":"route","ok":true}}],"next_action":"none"}}"#,
                    p.trim_start_matches("/v1/explain/")
                ),
            ),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        });

        let bridge = KoiBridge::new(Some(server.url.clone()));
        let ctx = bridge
            .fetch_space_context()
            .expect("fetch_space_context should succeed");

        assert!(ctx.summary.connected);
        assert_eq!(ctx.summary.koi_url, server.url);
        assert_eq!(ctx.summary.koi_version, "0.1.0-dev.0");
        assert_eq!(ctx.summary.space_name, "home");
        assert_eq!(ctx.summary.suffix, "internal");
        assert_eq!(ctx.summary.machine_name, "LEO-DESKTOP-01");
        assert_eq!(
            ctx.summary.s2_https_url.as_deref(),
            Some("https://s2.leo-desktop-01.internal")
        );
        assert_eq!(ctx.summary.local_routes.len(), 2);
        assert_eq!(ctx.summary.local_offers_count, 2);

        assert_eq!(ctx.verified_set.len(), 3);
        assert!(ctx.verified_set.contains("leo-desktop-01"));
        assert!(ctx.verified_set.contains("gpu-rig-02"));
        assert!(ctx.verified_set.contains("stone-coral-prairie"));
        assert_eq!(ctx.summary.verified_machines.len(), 3);

        // `LEO-DESKTOP-01` has local S² route & `gpu-rig-02` advertises `_s2._tcp`,
        // leaving only `stone-coral-prairie` as uninstrumented.
        assert_eq!(
            ctx.summary.uninstrumented_machines,
            vec![KoiPeerStub {
                name: "stone-coral-prairie".to_owned(),
                address: "192.168.1.242".to_owned(),
                koi_url: "https://koi.stone-coral-prairie.internal".to_owned(),
            }]
        );

        assert_eq!(
            ctx.mesh_s2_urls.get("leo-desktop-01").map(String::as_str),
            Some("https://s2.leo-desktop-01.internal")
        );
        assert_eq!(
            ctx.mesh_s2_urls.get("gpu-rig-02").map(String::as_str),
            Some("https://s2.gpu-rig-02.internal")
        );

        let explain = bridge
            .explain("s2 web/status")
            .expect("explain should return JSON");
        assert_eq!(explain.get("found").and_then(Value::as_bool), Some(true));
        assert_eq!(
            explain.get("target").and_then(Value::as_str),
            Some("s2%20web%2Fstatus")
        );
    }

    #[test]
    fn fleet_provider_enriches_verified_vs_ambient_and_falls_back_when_koi_unreachable() {
        let verified_peer_card = sample_card("GPU-Rig-02", 0);
        let ambient_peer_card = sample_card("rogue-laptop", 0);

        let peer1_card = verified_peer_card.clone();
        let peer1_server = MockKoiServer::start(move |req| {
            if req.method == "GET" && req.path == "/api/v1/s2?c=card" {
                (
                    200,
                    serde_json::to_string(&S2Response::Card(peer1_card.clone())).unwrap(),
                )
            } else {
                (404, r#"{"error":"not found"}"#.to_owned())
            }
        });

        let peer2_card = ambient_peer_card.clone();
        let peer2_server = MockKoiServer::start(move |req| {
            if req.method == "GET" && req.path == "/api/v1/s2?c=card" {
                (
                    200,
                    serde_json::to_string(&S2Response::Card(peer2_card.clone())).unwrap(),
                )
            } else {
                (404, r#"{"error":"not found"}"#.to_owned())
            }
        });

        let koi_server = MockKoiServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"version":"0.1.0-dev.0"}"#.to_owned()),
            ("GET", "/v1/certmesh/https-info") => (
                200,
                r#"{
                    "active": true,
                    "space_name": "lab",
                    "suffix": "internal",
                    "machine_name": "workstation",
                    "routes": [],
                    "mesh_routes": [
                        {
                            "prefix": "s2",
                            "machine": "gpu-rig-02",
                            "fqdn": "s2.gpu-rig-02.internal",
                            "url": "https://s2.gpu-rig-02.internal",
                            "address": "192.168.1.180",
                            "port": 443
                        }
                    ]
                }"#
                .to_owned(),
            ),
            ("POST", "/v1/query") => {
                let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
                match parsed.get("source").and_then(Value::as_str) {
                    Some("machines") => (
                        200,
                        r#"{"value":[{"name":"GPU-Rig-02","is_local":false,"state":"member"}]}"#
                            .to_owned(),
                    ),
                    _ => (200, r#"{"value":[]}"#.to_owned()),
                }
            }
            ("GET", "/v1/explain/s2") => (
                200,
                r#"{"target":"s2","found":true,"verdict":"ok","steps":[]}"#.to_owned(),
            ),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        });

        let provider = MdnsFleetProvider::with_config(
            Duration::ZERO,
            vec![peer1_server.url.clone(), peer2_server.url.clone()],
        )
        .with_koi_url(Some(koi_server.url.clone()));

        let cards = provider
            .discover_cards()
            .expect("discover_cards with Koi should succeed");
        let gpu_rig = cards
            .iter()
            .find(|c| c.id == "GPU-Rig-02")
            .expect("verified peer present");
        let rogue = cards
            .iter()
            .find(|c| c.id == "rogue-laptop")
            .expect("ambient peer present");

        assert_eq!(gpu_rig.trust, CardTrust::Verified);
        assert_eq!(gpu_rig.https_url, "https://s2.gpu-rig-02.internal");
        assert_eq!(rogue.trust, CardTrust::Ambient);
        assert!(rogue.https_url.is_empty());

        let summary = provider
            .koi_space_summary()
            .expect("koi_space_summary should be Some");
        assert!(summary.connected);
        assert_eq!(summary.space_name, "lab");
        assert!(provider.koi_explain("s2").is_some());

        // Graceful fallback when Koi is unreachable (works alone).
        let offline_provider = MdnsFleetProvider::with_config(
            Duration::ZERO,
            vec![peer1_server.url.clone()],
        )
        .with_koi_url(Some("http://127.0.0.1:1".to_owned()));

        let fallback_cards = offline_provider
            .discover_cards()
            .expect("discover_cards must succeed when Koi is unreachable");
        let peer = fallback_cards
            .iter()
            .find(|c| c.id == "GPU-Rig-02")
            .expect("peer discovered without Koi");
        assert_eq!(peer.trust, CardTrust::Ambient);
        assert!(peer.https_url.is_empty());
        assert!(offline_provider.koi_space_summary().is_none());
        assert!(offline_provider.koi_explain("s2").is_none());
    }

    #[test]
    fn koi_republishes_both_offers_on_restart_and_retries_interrupted_replacements() {
        use std::sync::atomic::AtomicUsize;
        let epoch = Arc::new(AtomicUsize::new(1));
        let current = epoch.clone();
        let server = MockKoiServer::start(move |req| {
            let id = current.load(Ordering::SeqCst);
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/v1/status") => (
                    200,
                    serde_json::json!({"instance_id":id.to_string()}).to_string(),
                ),
                ("PUT", "/v1/routes") => (200, "{}".into()),
                ("GET", "/v1/certmesh/https-info") if id == 1 => (
                    200,
                    r#"{"active":false,"machine_name":null,"space_name":null,"suffix":null}"#
                        .into(),
                ),
                ("GET", "/v1/certmesh/https-info") => (
                    200,
                    serde_json::json!({"active":true,"routes":[{
                        "prefix":"s2","url":"https://s2.node.lab.internal",
                        "upstream":if id==6 {"127.0.0.1:7722"} else {"127.0.0.1:17722"}
                    }]})
                    .to_string(),
                ),
                ("PUT", "/v1/offers") if id == 2 => (503, "{}".into()),
                ("PUT", "/v1/offers") if id == 3 => {
                    current.store(4, Ordering::SeqCst);
                    (200, "{}".into())
                }
                ("PUT", "/v1/offers") | ("POST", "/v1/evidence/readiness") => (200, "{}".into()),
                _ => (404, "{}".into()),
            }
        });
        let bridge = KoiBridge::new(Some(server.url.clone()));
        assert!(KoiRegistrar::pending(bridge.clone(), 7722, 7722).is_none());
        assert!(KoiRegistrar::pending(KoiBridge::disabled(), 7722, 17722).is_none());
        let mut reg = KoiRegistrar::pending(bridge, 7722, 17722).unwrap();
        let card = sample_card("node", 0);
        assert!(reg.refresh(&card, Some("1")).unwrap());
        assert!(!reg.refresh(&card, None).unwrap());
        epoch.store(2, Ordering::SeqCst);
        assert!(reg.refresh(&card, Some("1")).is_err());
        assert!(reg.refresh(&card, Some("2")).is_err());
        assert!(reg.published_instance.is_none());
        epoch.store(3, Ordering::SeqCst);
        assert!(reg.refresh(&card, None).is_err());
        assert!(reg.published_instance.is_none());
        assert!(reg.refresh(&card, Some("4")).unwrap());
        // Same-daemon reconnect reconciles too. Routine heartbeats only refresh evidence.
        assert!(reg.refresh(&card, Some("4")).unwrap());
        assert!(!reg.refresh(&card, None).unwrap());
        epoch.store(5, Ordering::SeqCst);
        assert!(reg.refresh(&card, None).unwrap());
        assert_eq!(reg.s2_https_url(), Some("https://s2.node.lab.internal"));
        let before = server.requests();
        assert_eq!(before.iter().filter(|r| r.path == "/v1/routes").count(), 1);
        let puts: Vec<_> = before.iter().filter(|r| r.path == "/v1/offers").collect();
        assert_eq!(puts.len(), 6);
        for (i, req) in puts.iter().enumerate() {
            let body: Value = serde_json::from_str(&req.body).unwrap();
            assert_eq!(body["owner"], "s2");
            assert_eq!(body["offers"].as_array().unwrap().len(), 2);
            for (index, stable_id) in ["s2-web", "s2-mcp"].iter().enumerate() {
                let row = &body["offers"][index];
                assert_eq!(row["stable_id"], *stable_id);
                assert_eq!(row["port"], 17722);
                assert_eq!(row["generation"], "node:17722");
                assert_eq!(row["lifetime"], "session");
                assert_eq!(
                    row["exposure"],
                    if i == 0 { "local_only" } else { "mesh_https" }
                );
            }
        }
        let evidence: Vec<Value> = before
            .iter()
            .filter(|r| r.path == "/v1/evidence/readiness")
            .map(|r| serde_json::from_str(&r.body).unwrap())
            .collect();
        assert_eq!(evidence.len(), 18);
        for set in evidence.as_chunks::<3>().0 {
            assert_eq!(set[0]["endpoint_id"], "ep:s2:s2-web:127.0.0.1:17722");
            assert_eq!(set[1]["endpoint_id"], "ep:s2:s2-mcp:127.0.0.1:17722");
            assert_eq!(set[2]["observer"], "s2.doctor");
        }
        epoch.store(6, Ordering::SeqCst);
        assert!(reg.refresh(&card, Some("6")).is_err());
        reg.shutdown();
        assert!(!reg.refresh(&card, None).unwrap());
        assert!(
            server.requests()[before.len()..]
                .iter()
                .all(|r| r.method == "GET")
        );
    }

    #[test]
    fn koi_registrar_register_update_health_and_shutdown_lifecycle() {
        let server = MockKoiServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"version":"0.1.0-dev.0","instance_id":"running"}"#.to_owned()),
            ("PUT", "/v1/routes") => (
                200,
                r#"{"ok":true,"url":"https://s2.leo-desktop-01.internal"}"#.to_owned(),
            ),
            ("GET", "/v1/certmesh/https-info") => (
                200,
                r#"{
                    "active": true,
                    "space_name": "home",
                    "suffix": "internal",
                    "machine_name": "LEO-DESKTOP-01",
                    "routes": [
                        {
                            "prefix": "s2",
                            "fqdn": "s2.leo-desktop-01.internal",
                            "url": "https://s2.leo-desktop-01.internal",
                            "upstream": "127.0.0.1:17722",
                            "source": "api",
                            "loopback_only": false
                        }
                    ],
                    "mesh_routes": []
                }"#
                .to_owned(),
            ),
            ("PUT", "/v1/offers") => (200, r#"{"ok":true}"#.to_owned()),
            ("POST", "/v1/evidence/readiness") => (200, r#"{"ok":true}"#.to_owned()),
            ("DELETE", "/v1/routes/s2") => (204, String::new()),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        });

        let healthy_card = sample_card("LEO-DESKTOP-01", 0);
        let mut registrar = KoiRegistrar::register(Some(&server.url), &healthy_card, 7722, 17722)
            .expect("registrar should connect to mock Koi");

        assert_eq!(registrar.space_name(), "home");
        assert_eq!(
            registrar.s2_https_url(),
            Some("https://s2.leo-desktop-01.internal")
        );

        let attention_card = sample_card("LEO-DESKTOP-01", 2);
        registrar.update_health(&attention_card);

        // Explicit shutdown + subsequent Drop must only clean up once.
        registrar.shutdown();
        drop(registrar);

        let reqs = server.requests();
        let put_route = reqs
            .iter()
            .find(|r| r.method == "PUT" && r.path == "/v1/routes")
            .expect("PUT /v1/routes recorded");
        let put_route_json: Value = serde_json::from_str(&put_route.body).unwrap();
        assert_eq!(put_route_json["prefix"], "s2");
        assert_eq!(put_route_json["upstream"], "127.0.0.1:17722");
        assert_eq!(put_route_json["path"], "");
        assert_eq!(put_route_json["loopback_only"], false);

        let put_offers: Vec<&RecordedRequest> = reqs
            .iter()
            .filter(|r| r.method == "PUT" && r.path == "/v1/offers")
            .collect();
        assert_eq!(
            put_offers.len(),
            2,
            "expected initial offers registration and shutdown clear"
        );
        let initial_offers: Value = serde_json::from_str(&put_offers[0].body).unwrap();
        assert_eq!(initial_offers["owner"], "s2");
        let offers_arr = initial_offers["offers"].as_array().unwrap();
        assert_eq!(offers_arr.len(), 2);
        assert_eq!(offers_arr[0]["stable_id"], "s2-web");
        assert_eq!(offers_arr[0]["kind"], "_http._tcp");
        assert_eq!(offers_arr[0]["generation"], "leo-desktop-01:17722");
        assert_eq!(offers_arr[0]["exposure"], "mesh_https");
        assert_eq!(offers_arr[0]["readiness"]["mode"], "reported");
        assert_eq!(offers_arr[1]["stable_id"], "s2-mcp");
        assert_eq!(offers_arr[1]["kind"], "_mcp._tcp");

        let cleared_offers: Value = serde_json::from_str(&put_offers[1].body).unwrap();
        assert_eq!(cleared_offers["owner"], "s2");
        assert_eq!(cleared_offers["offers"].as_array().unwrap().len(), 0);

        let readiness_reqs: Vec<&RecordedRequest> = reqs
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/v1/evidence/readiness")
            .collect();
        // register -> (s2.endpoint ok=true, s2.doctor ok=true)
        // update_health(attention_card) -> (s2.endpoint ok=true, s2.doctor ok=false)
        // shutdown -> (s2.endpoint ok=false)
        assert_eq!(readiness_reqs.len(), 8);

        let parsed_evs: Vec<Value> = readiness_reqs
            .iter()
            .map(|r| serde_json::from_str::<Value>(&r.body).unwrap())
            .filter(|r| !r["endpoint_id"].as_str().unwrap().contains(":s2-mcp:"))
            .collect();

        // 1. Register: endpoint ready + doctor ok
        assert_eq!(parsed_evs[0]["endpoint_id"], "ep:s2:s2-web:127.0.0.1:17722");
        assert_eq!(parsed_evs[0]["generation"], "leo-desktop-01:17722");
        assert_eq!(parsed_evs[0]["observer"], "s2.endpoint");
        assert_eq!(parsed_evs[0]["kind"], "http");
        assert_eq!(parsed_evs[0]["ok"], true);
        assert_eq!(parsed_evs[0]["ttl_ms"], 90_000);

        assert_eq!(parsed_evs[1]["observer"], "s2.doctor");
        assert_eq!(parsed_evs[1]["kind"], "doctor");
        assert_eq!(parsed_evs[1]["ok"], true);
        assert!(
            parsed_evs[1]["detail"]
                .as_str()
                .unwrap()
                .contains("coverage=available")
        );

        // 2. Attention card (2 anomalies): endpoint stays READY, doctor reports ok=false!
        assert_eq!(parsed_evs[2]["observer"], "s2.endpoint");
        assert_eq!(parsed_evs[2]["kind"], "http");
        assert_eq!(parsed_evs[2]["ok"], true);

        assert_eq!(parsed_evs[3]["observer"], "s2.doctor");
        assert_eq!(parsed_evs[3]["kind"], "doctor");
        assert_eq!(parsed_evs[3]["ok"], false);
        let attention_detail = parsed_evs[3]["detail"].as_str().unwrap();
        assert!(attention_detail.contains("attention"), "got: {attention_detail}");
        assert!(
            attention_detail.contains("coverage=available"),
            "got: {attention_detail}"
        );

        // 3. Shutdown: endpoint marked unavailable exactly once.
        assert_eq!(parsed_evs[4]["observer"], "s2.endpoint");
        assert_eq!(parsed_evs[4]["kind"], "http");
        assert_eq!(parsed_evs[4]["ok"], false);

        let delete_routes: Vec<&RecordedRequest> = reqs
            .iter()
            .filter(|r| r.method == "DELETE" && r.path == "/v1/routes/s2")
            .collect();
        assert_eq!(
            delete_routes.len(),
            1,
            "DELETE /v1/routes/s2 must execute exactly once across shutdown + Drop"
        );

        // Silent None when Koi is unreachable.
        assert!(KoiRegistrar::register(Some("http://127.0.0.1:1"), &healthy_card, 7722, 17722).is_none());
    }

    #[test]
    fn koi_registrar_decouples_endpoint_readiness_from_attention_and_indeterminate_health() {
        let server = MockKoiServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"version":"0.1.0-dev.0"}"#.to_owned()),
            ("PUT", "/v1/routes") => (200, r#"{"ok":true}"#.to_owned()),
            ("GET", "/v1/certmesh/https-info") => (200, r#"{"active":false}"#.to_owned()),
            ("PUT", "/v1/offers") => (200, r#"{"ok":true}"#.to_owned()),
            ("POST", "/v1/evidence/readiness") => (200, r#"{"ok":true}"#.to_owned()),
            ("DELETE", "/v1/routes/s2") => (204, String::new()),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        });

        let mut attention_card = sample_card("workstation-01", 1);
        attention_card.health = CardHealth::Attention;
        attention_card.coverage = CoverageState::Available;

        let mut registrar = KoiRegistrar::register(Some(&server.url), &attention_card, 7722, 17722)
            .expect("registrar should connect");

        // Indeterminate host health (e.g., partial observation coverage) still keeps endpoint ready.
        let mut indeterminate_card = sample_card("workstation-01", 0);
        indeterminate_card.health = CardHealth::Indeterminate;
        indeterminate_card.coverage = CoverageState::Partial;
        registrar.update_health(&indeterminate_card);

        // Explicit listener error can mark the endpoint unready independently.
        registrar.update_endpoint_readiness(false, "listener error: bind reset");

        registrar.shutdown();

        let readiness_evs: Vec<Value> = server
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/v1/evidence/readiness")
            .map(|r| serde_json::from_str::<Value>(&r.body).unwrap())
            .filter(|r| !r["endpoint_id"].as_str().unwrap().contains(":s2-mcp:"))
            .collect();

        // Expected sequence:
        // [0] register -> s2.endpoint ok=true
        // [1] register -> s2.doctor ok=false (attention)
        // [2] update_health(indeterminate) -> s2.endpoint ok=true
        // [3] update_health(indeterminate) -> s2.doctor ok=false (indeterminate, coverage=partial)
        // [4] update_endpoint_readiness(false) -> s2.endpoint ok=false (listener error)
        // [5] shutdown -> s2.endpoint ok=false
        assert_eq!(readiness_evs.len(), 6);

        assert_eq!(readiness_evs[0]["observer"], "s2.endpoint");
        assert_eq!(readiness_evs[0]["ok"], true);

        assert_eq!(readiness_evs[1]["observer"], "s2.doctor");
        assert_eq!(readiness_evs[1]["ok"], false);
        assert!(readiness_evs[1]["detail"].as_str().unwrap().contains("attention"));

        assert_eq!(readiness_evs[2]["observer"], "s2.endpoint");
        assert_eq!(readiness_evs[2]["ok"], true);

        assert_eq!(readiness_evs[3]["observer"], "s2.doctor");
        assert_eq!(readiness_evs[3]["ok"], false);
        let indet_detail = readiness_evs[3]["detail"].as_str().unwrap();
        assert!(indet_detail.contains("indeterminate"), "got: {indet_detail}");
        assert!(indet_detail.contains("coverage=partial"), "got: {indet_detail}");

        assert_eq!(readiness_evs[4]["observer"], "s2.endpoint");
        assert_eq!(readiness_evs[4]["ok"], false);
        assert!(
            readiness_evs[4]["detail"]
                .as_str()
                .unwrap()
                .contains("listener error")
        );

        assert_eq!(readiness_evs[5]["observer"], "s2.endpoint");
        assert_eq!(readiness_evs[5]["ok"], false);
    }

    #[test]
    fn koi_bridge_rejects_expired_revoked_machines_and_expired_evidence() {
        let server = MockKoiServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"version":"0.1.0-dev.0"}"#.to_owned()),
            ("GET", "/v1/certmesh/https-info") => (
                200,
                r#"{
                    "active": true,
                    "space_name": "lab",
                    "suffix": "internal",
                    "machine_name": "ctrl-01",
                    "routes": [],
                    "mesh_routes": [
                        {
                            "prefix": "s2",
                            "machine": "fresh-node",
                            "url": "https://s2.fresh-node.internal",
                            "address": "192.168.1.10"
                        },
                        {
                            "prefix": "s2",
                            "machine": "revoked-node",
                            "url": "https://s2.revoked-node.internal",
                            "address": "192.168.1.11"
                        },
                        {
                            "prefix": "s2",
                            "machine": "expired-cert-node",
                            "url": "https://s2.expired-cert-node.internal",
                            "address": "192.168.1.12"
                        },
                        {
                            "prefix": "s2",
                            "machine": "expired-route-node",
                            "url": "https://s2.expired-route-node.internal",
                            "address": "192.168.1.13",
                            "expires_at": "2025-01-01T00:00:00Z"
                        }
                    ]
                }"#
                .to_owned(),
            ),
            ("POST", "/v1/query") => {
                let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
                match parsed.get("source").and_then(Value::as_str) {
                    Some("machines") => (
                        200,
                        r#"{"value":[
                            {"machine_key_id":"mk_fresh","name":"fresh-node","is_local":false,"state":"member","expires_at":"2030-01-01T00:00:00Z"},
                            {"machine_key_id":"mk_revoked","name":"revoked-node","is_local":false,"state":"revoked"},
                            {"machine_key_id":"mk_exp","name":"expired-cert-node","is_local":false,"state":"member","expires_at":"2024-06-01T00:00:00Z"},
                            {"machine_key_id":"mk_exproute","name":"expired-route-node","is_local":false,"state":"member"}
                        ]}"#
                        .to_owned(),
                    ),
                    Some("evidence") => (
                        200,
                        r#"{"value":[
                            {"generation":"fresh-node:7722","observer":"s2.endpoint","kind":"http","ok":true,"observed_at_ms":1760000000000,"expires_at_ms":1800000000000},
                            {"generation":"expired-ev-node:7722","observer":"s2.endpoint","kind":"http","ok":true,"observed_at_ms":1700000000000,"expires_at_ms":1750000000000}
                        ]}"#
                        .to_owned(),
                    ),
                    _ => (200, r#"{"value":[]}"#.to_owned()),
                }
            }
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        });

        let bridge = KoiBridge::new(Some(server.url.clone()));
        // Deterministic clock: 2026-06-01T00:00:00Z (~1_780_272_000_000 ms)
        let now_ms = 1_780_272_000_000_u64;
        let ctx = bridge
            .fetch_space_context_at(now_ms)
            .expect("space context should resolve");

        assert!(ctx.verified_set.contains("fresh-node"));
        assert_eq!(
            ctx.verified_identities.get("fresh-node").map(String::as_str),
            Some("mk_fresh")
        );
        assert_eq!(
            ctx.mesh_s2_urls.get("fresh-node").map(String::as_str),
            Some("https://s2.fresh-node.internal")
        );
        assert_eq!(ctx.endpoint_readiness.get("fresh-node"), Some(&true));

        // Expired evidence must not be reported as live endpoint readiness.
        assert_eq!(ctx.endpoint_readiness.get("expired-ev-node"), None);

        // Revoked / expired cert / expired route must NEVER be verified or retain https_url.
        for bad in ["revoked-node", "expired-cert-node", "expired-route-node"] {
            assert!(
                !ctx.verified_set.contains(bad),
                "`{bad}` must not be in verified_set"
            );
            assert!(
                ctx.expired_or_revoked_set.contains(bad),
                "`{bad}` must be recorded in expired_or_revoked_set"
            );
            assert!(
                !ctx.mesh_s2_urls.contains_key(bad),
                "`{bad}` must not retain an https_url"
            );
        }

        // Verify PeerSignals separates all signals cleanly.
        let mut fresh_card = sample_card("fresh-node", 1);
        fresh_card.address = "192.168.1.10".to_owned();
        fresh_card.port = 7722;
        fresh_card.trust = CardTrust::Verified;
        fresh_card.https_url = "https://s2.fresh-node.internal".to_owned();

        let fresh_signals = PeerSignals::from_card_and_koi(&fresh_card, Some(&ctx));
        assert_eq!(fresh_signals.discovered_address, "192.168.1.10:7722");
        assert_eq!(fresh_signals.verified_identity.as_deref(), Some("mk_fresh"));
        assert_eq!(
            fresh_signals.https_url.as_deref(),
            Some("https://s2.fresh-node.internal")
        );
        assert_eq!(fresh_signals.endpoint_ready, Some(true));
        assert_eq!(fresh_signals.host_health, CardHealth::Attention);
        assert_eq!(fresh_signals.coverage, CoverageState::Available);
        assert!(!fresh_signals.trust_expired);
        assert_eq!(fresh_signals.assurance, TransportAssurance::KoiVerified);

        let mut revoked_card = sample_card("revoked-node", 0);
        revoked_card.address = "192.168.1.11".to_owned();
        revoked_card.port = 7722;
        revoked_card.trust = CardTrust::Verified;
        revoked_card.https_url = "https://s2.revoked-node.internal".to_owned();

        let revoked_signals = PeerSignals::from_card_and_koi(&revoked_card, Some(&ctx));
        assert!(revoked_signals.trust_expired);
        assert_eq!(revoked_signals.verified_identity, None);
        assert_eq!(revoked_signals.https_url, None);
        assert_eq!(revoked_signals.assurance, TransportAssurance::Unavailable);
    }

    #[test]
    fn koi_bridge_fetches_and_validates_web_root_pem() {
        let valid_pem = "-----BEGIN CERTIFICATE-----\nMIIBIjANBgkq\n-----END CERTIFICATE-----\n";
        let server = MockKoiServer::start(move |req| match (req.method.as_str(), req.path.as_str())
        {
            ("GET", "/v1/certmesh/web-root") => (200, valid_pem.to_owned()),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        });

        let bridge = KoiBridge::new(Some(server.url.clone()));
        let pem = bridge
            .fetch_web_root_pem()
            .expect("valid PEM should be returned");
        assert!(pem.contains("-----BEGIN CERTIFICATE-----"));
        assert!(pem.contains("-----END CERTIFICATE-----"));

        let bad_server = MockKoiServer::start(|_| (200, "not-a-cert".to_owned()));
        let bad_bridge = KoiBridge::new(Some(bad_server.url.clone()));
        assert!(bad_bridge.fetch_web_root_pem().is_err());
    }
}
