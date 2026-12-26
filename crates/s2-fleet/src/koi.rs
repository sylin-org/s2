use crate::http_client;
use koi_wire::{
    Answer, ClientError, ClientTimeouts, Coverage, DaemonStatus, EvidenceRow, ExposurePolicy,
    KoiClient, Lifetime, Locality, MachineRow, MdnsRecordRow, MeshPeerRow, OfferRow, OfferSpec,
    PeersResponse, QueryRequest, ReadinessMode, ReadinessReport, ReplaceOffersRequest, Source,
    TrustState, member::valid_key_id,
};
use linqr_wire::{WireFilter, WireOp};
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
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
};

/// Default local Koi HTTP control-plane URL when `KOI_URL` and `S2_KOI_URL` are unset.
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

        let has_https = https_url.as_deref().is_some_and(|u| {
            u.len() > 8
                && u.get(..8)
                    .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        });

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
    local: bool,
    token_file: Option<PathBuf>,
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

/// Optional daemon connection. Only a literal loopback origin can carry credentials.
#[derive(Clone, Debug)]
pub struct KoiBridge {
    endpoint: Option<KoiEndpoint>,
}

fn private_token(path: &Path) -> Option<String> {
    const LIMIT: u64 = 4096;
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None;
        } // reparse point
    }
    let mut text = String::new();
    if file.take(LIMIT + 1).read_to_string(&mut text).ok()? as u64 > LIMIT {
        return None;
    }
    let value = text.trim();
    (!value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic())).then(|| value.to_owned())
}

impl KoiBridge {
    pub fn from_env() -> Self {
        Self::configured(|key| std::env::var_os(key))
    }

    fn configured(get: impl Fn(&str) -> Option<OsString>) -> Self {
        if ["KOI_DISABLED", "S2_NO_KOI"].iter().any(|key| {
            get(key).is_some_and(|v| {
                let v = v.to_string_lossy();
                v.trim() == "1" || v.trim().eq_ignore_ascii_case("true")
            })
        }) {
            return Self::disabled();
        }
        let url = ["KOI_URL", "S2_KOI_URL"]
            .iter()
            .filter_map(|key| get(key))
            .map(|v| v.to_string_lossy().trim().to_owned())
            .find(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_KOI_URL.into());
        let mut bridge = Self::new(Some(url));
        if let (Some(endpoint), Some(path)) = (&mut bridge.endpoint, get("KOI_TOKEN_FILE")) {
            if !endpoint.local || path.is_empty() {
                return Self::disabled();
            }
            endpoint.token_file = Some(path.into());
        }
        bridge
    }

    pub fn new(url: Option<String>) -> Self {
        let Some(raw) = url else {
            return Self::disabled();
        };
        let url = raw.trim().trim_end_matches('/');
        let Ok(parsed) = http_client::parse_peer_url(url) else {
            return Self::disabled();
        };
        if url.contains(['@', '?', '#', '\\'])
            || url.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Self::disabled();
        }
        let ip = parsed.host.parse::<std::net::IpAddr>().ok();
        let local = parsed.base_path.is_empty() && ip.is_some_and(|ip| ip.is_loopback());
        let host = match ip {
            Some(std::net::IpAddr::V6(v6)) => format!("[{v6}]"),
            _ => parsed.host,
        };
        let raw_url = format!("http://{host}:{}{}", parsed.port, parsed.base_path);
        Self {
            endpoint: Some(KoiEndpoint {
                raw_url,
                local,
                token_file: None,
            }),
        }
    }

    /// Reopen the token on each connection so a rotation takes effect on reconnect.
    pub fn client(&self) -> Option<KoiClient> {
        let endpoint = self.endpoint.as_ref()?;
        let client = KoiClient::new(&endpoint.raw_url).with_timeouts(ClientTimeouts {
            connect: KOI_CONNECT_TIMEOUT,
            request: KOI_READ_TIMEOUT,
            body: KOI_READ_TIMEOUT,
            sse_idle: Some(Duration::from_secs(45)),
        });
        Some(match &endpoint.token_file {
            Some(path) => client.with_token(private_token(path)?),
            None => client,
        })
    }

    // FleetProvider also runs inside Tokio. Never enter a nested runtime on its worker.
    fn call<T: Send, F: Future<Output = Result<T, ClientError>>>(
        &self,
        op: impl FnOnce(KoiClient) -> F + Send,
    ) -> Result<T, ClientError> {
        let client = self
            .client()
            .ok_or_else(|| ClientError::InvalidRequest("Koi client unavailable".into()))?;
        let run = move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| ClientError::Transport("Koi runtime unavailable".into()))?;
            rt.block_on(op(client))
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return run();
        }
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .spawn_scoped(scope, run)
                .ok()
                .and_then(|t| t.join().ok())
                .ok_or_else(|| ClientError::Transport("Koi worker unavailable".into()))?
        })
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
            info.mesh_routes
                .iter()
                .filter(|row| row.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX))
                .count()
        });
        let https_info = snapshot.unwrap_or_default();
        // A denied, malformed or unavailable inventory must never be replaced
        // with less authoritative legacy route hints.
        let inventory = self.inventory().ok()?;
        let legacy = inventory.is_none();
        let machines = legacy.then(|| self.machines(None, now_unix_secs)).flatten();
        let roster_stale = match &inventory {
            Some(view) => view.roster_stale || view.coverage != Coverage::Available,
            None => machines.is_none(),
        };
        let machine_name = inventory
            .as_ref()
            .map(|v| v.local_machine.clone())
            .unwrap_or_else(|| {
                if https_info.machine_name.is_empty() {
                    machines
                        .iter()
                        .flatten()
                        .find(|m| m.is_local)
                        .map(|m| m.name.clone())
                        .unwrap_or_default()
                } else {
                    https_info.machine_name.trim().to_owned()
                }
            });
        let machine_name_lower = machine_name.to_ascii_lowercase();
        let suffix = inventory
            .as_ref()
            .map(|v| v.suffix.clone())
            .unwrap_or_else(|| https_info.suffix.trim().to_owned());
        let suffix_lower = suffix.to_ascii_lowercase();
        let mdns_records = self
            .rows::<MdnsRecordRow>(Source::MdnsRecords)
            .unwrap_or_default();
        let offers = self.rows::<OfferRow>(Source::Offers).unwrap_or_default();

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
            if legacy && mr.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX) {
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

        if !roster_stale
            && let Some(ref url) = s2_https_url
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

        let mut verified_identities = BTreeMap::new();
        let mut verified_machines = Vec::new();
        let mut uninstrumented_machines = Vec::new();
        let mut endpoint_readiness = BTreeMap::new();
        let mut members = BTreeMap::new();
        let remote_route_count = if let Some(view) = inventory {
            let mut count = 0;
            for peer in view.peers {
                let key = peer.machine_name.clone();
                if roster_stale || peer.trust_state != TrustState::Verified {
                    expired_or_revoked_set.insert(key);
                    continue;
                }
                if let Some(ready) = peer.endpoint_ready {
                    endpoint_readiness.insert(key.clone(), ready);
                }
                if !peer.is_local && peer.member_callable && peer.endpoint_ready != Some(false) {
                    count += 1;
                    mesh_s2_urls.insert(key.clone(), peer.https_url);
                }
                members.insert(key, (peer.machine_name, peer.machine_key_id, peer.is_local));
            }
            Some(count)
        } else {
            for m in machines.into_iter().flatten() {
                let key = m.name.trim().to_ascii_lowercase();
                if key.is_empty() || is_machine_trust_invalid(&m) || members.contains_key(&key) {
                    expired_or_revoked_set.insert(key);
                    continue;
                }
                members.insert(key, (m.name, m.machine_key_id, m.is_local));
            }
            let mut latest = BTreeMap::new();
            for ev in self
                .rows::<EvidenceRow>(Source::Evidence)
                .unwrap_or_default()
            {
                if ev.observer == "s2.endpoint"
                    && ev.kind == "http"
                    && ev.expires_at_ms > now_unix_ms
                    && ev.observed_at_ms <= now_unix_ms
                    && let Some(host) = extract_generation_host(&ev.generation)
                    && latest.get(&host).is_none_or(|ts| ev.observed_at_ms >= *ts)
                {
                    latest.insert(host.clone(), ev.observed_at_ms);
                    endpoint_readiness.insert(host, ev.ok);
                }
            }
            remote_route_count
        };
        for key in &expired_or_revoked_set {
            members.remove(key);
            mesh_s2_urls.remove(key);
        }
        for (key, (name, id, local)) in members {
            verified_machines.push(name.clone());
            if !s2_mdns_instances.contains(&key)
                && !mesh_s2_urls.contains_key(&key)
                && !(local_s2_present && (local || key == machine_name_lower))
            {
                let (address, koi_url) = mesh_peer_info.remove(&key).unwrap_or_default();
                uninstrumented_machines.push(KoiPeerStub {
                    name,
                    address,
                    koi_url,
                });
            }
            verified_identities.insert(key, id);
        }
        let verified_set = verified_identities.keys().cloned().collect();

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

    /// Queries `GET /v1/explain/{percent_encoded_target}` on the local Koi daemon.
    pub fn explain(&self, target: &str) -> Option<Value> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return None;
        }
        let encoded = koi_wire::client::percent_encode_segment(trimmed);
        self.get_json(&format!("/v1/explain/{encoded}")).ok()
    }

    fn get_status(&self) -> Option<DaemonStatus> {
        self.call(|c| async move { c.status().await }).ok()
    }

    pub(crate) fn is_local(&self) -> bool {
        self.endpoint
            .as_ref()
            .is_some_and(|endpoint| endpoint.local)
    }

    pub(crate) fn inventory(&self) -> Result<Option<PeersResponse>, ClientError> {
        let view = match self.call(|c| async move { c.mesh_peers(KOI_ROUTE_PREFIX).await }) {
            Err(ClientError::Api { status: 404, .. }) => return Ok(None),
            result => result?,
        };
        let mut names = HashSet::new();
        let mut keys = HashSet::new();
        if view.prefix != KOI_ROUTE_PREFIX
            || view.peers.iter().any(|p| {
                !valid_peer(p, &view)
                    || !names.insert(&p.machine_name)
                    || !keys.insert(&p.machine_key_id)
            })
        {
            return Err(ClientError::Decode(
                "inconsistent Koi peer inventory".into(),
            ));
        }
        Ok(Some(view))
    }

    fn query(&self, req: QueryRequest) -> Option<Value> {
        let answer: Answer<Value> = self.call(|c| async move { c.ask(&req).await }).ok()?;
        (answer.coverage == Coverage::Available).then_some(answer.value)
    }

    fn rows<T: DeserializeOwned>(&self, source: Source) -> Option<Vec<T>> {
        let mut req = QueryRequest::rows(source);
        req.query.take = Some(256);
        serde_json::from_value(self.query(req)?).ok()
    }

    // The 2.0 API may include legacy expiry fields outside MachineRow.
    fn machines(&self, filter: Option<(&str, Value)>, now: u64) -> Option<Vec<MachineRow>> {
        let mut req = QueryRequest::rows(Source::Machines);
        req.query.take = Some(if filter.is_some() { 2 } else { 256 });
        req.query.filter = filter.map(|(field, value)| WireFilter::Predicate {
            field: field.into(),
            op: WireOp::Eq,
            value: Some(value),
        });
        let mut value = self.query(req)?;
        for row in value.as_array_mut()? {
            if row["expired"] == true
                || parse_expiry_unix_secs(&row["expires_at"]).is_some_and(|expiry| expiry <= now)
            {
                row["state"] = Value::from("expired");
            }
        }
        serde_json::from_value(value).ok()
    }

    pub(crate) fn pinned_member(&self, target: &str, pin: &str) -> bool {
        let Some(rows) = self.machines(
            Some(("machine_key_id", pin.into())),
            current_unix_ms() / 1000,
        ) else {
            return false;
        };
        matches!(rows.as_slice(),[member] if member.machine_key_id==pin && member.name.eq_ignore_ascii_case(target)
            && !member.is_local && !is_machine_trust_invalid(member))
    }

    // Only called after the peer inventory endpoint returns 404. Require
    // exactly one live route and a matching remote identity in the old roster.
    pub(super) fn legacy_target(
        &self,
        matches: impl Fn(&str, &str) -> bool,
    ) -> Option<(String, String)> {
        let info = self.get_https_info()?;
        if !info.active || info.machine_name.is_empty() {
            return None;
        }
        let now = current_unix_ms() / 1000;
        let mut routes = info.mesh_routes.iter().filter(|r| {
            r.prefix == KOI_ROUTE_PREFIX && matches(&r.machine, r.url.trim_end_matches('/'))
        });
        let route = routes.next()?;
        let fqdn = crate::member::authority(&route.machine, &info.suffix)?;
        if routes.next().is_some()
            || is_route_expired(route, now)
            || route.url.trim_end_matches('/') != format!("https://{fqdn}")
            || fqdn == crate::member::authority(&info.machine_name, &info.suffix)?
        {
            return None;
        }
        let machines = self.machines(None, now)?;
        let mut candidates = machines
            .iter()
            .filter(|m| m.name.eq_ignore_ascii_case(&route.machine));
        let peer = candidates.next()?;
        if candidates.next().is_some()
            || peer.is_local
            || is_machine_trust_invalid(peer)
            || !valid_key_id(&peer.machine_key_id)
            || !self.pinned_member(&peer.name, &peer.machine_key_id)
        {
            return None;
        }
        Some((fqdn, peer.machine_key_id.clone()))
    }

    /// Resolve only from the local daemon. IPC still authenticates each caller.
    pub fn local_member(&self) -> Option<(String, String)> {
        if !self.endpoint.as_ref()?.local {
            return None;
        }
        if let Some(view) = self.inventory().ok()? {
            if view.roster_stale || view.coverage != Coverage::Available {
                return None;
            }
            let peer = view
                .peers
                .into_iter()
                .find(|p| p.is_local && p.trust_state == TrustState::Verified)?;
            return Some((peer.fqdn, peer.machine_key_id));
        }
        let info = self.get_https_info()?;
        let rows = self.machines(Some(("is_local", true.into())), current_unix_ms() / 1000)?;
        let [local] = rows.as_slice() else {
            return None;
        };
        let fqdn = crate::member::authority(&local.name, &info.suffix)?;
        (info.active
            && local.is_local
            && local.state == "member"
            && valid_key_id(&local.machine_key_id)
            && !is_machine_trust_invalid(local)
            && fqdn == crate::member::authority(&info.machine_name, &info.suffix)?)
        .then(|| (fqdn, local.machine_key_id.clone()))
    }

    pub(crate) fn lan_snapshot(&self) -> Option<Value> {
        self.get_json("/v1/certmesh/https-info").ok()
    }
    fn get_https_info(&self) -> Option<KoiHttpsInfoResponse> {
        self.get_json("/v1/certmesh/https-info").ok()
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, S2Error> {
        let bytes = self
            .call(|c| async move { c.request_bytes("GET", path, None, None).await })
            .map_err(api_error)?;
        serde_json::from_slice(&bytes).map_err(|_| S2Error::Adapter("Invalid Koi response".into()))
    }
}

fn valid_peer(peer: &MeshPeerRow, view: &PeersResponse) -> bool {
    let url = format!("https://{}", peer.fqdn);
    valid_key_id(&peer.machine_key_id)
        && peer.is_local == (peer.machine_name == view.local_machine)
        && koi_wire::sanitize_dns_label(&peer.machine_name) == peer.machine_name
        && koi_wire::member::valid_name(&peer.fqdn)
        && peer.fqdn == format!("s2.{}.{}", peer.machine_name, view.suffix)
        && (peer.https_url == url
            || peer
                .https_url
                .strip_prefix(&format!("{url}:"))
                .is_some_and(|port| {
                    port.parse::<u16>()
                        .is_ok_and(|n| n != 0 && n.to_string() == port)
                }))
}

// A daemon error body can contain reflected headers or request data.
fn api_error(error: ClientError) -> S2Error {
    match error {
        ClientError::Api { status, .. } => S2Error::Adapter(format!("Koi HTTP {status}")),
        _ => S2Error::Adapter("Koi request failed".into()),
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
            let payload = serde_json::to_vec(&req)
                .map_err(|_| S2Error::Adapter("Invalid Koi route".into()))?;
            let bytes = self
                .bridge
                .call(|c| async move {
                    c.request_bytes("PUT", "/v1/routes", Some(payload), None)
                        .await
                })
                .map_err(api_error)?;
            let row = serde_json::from_slice(&bytes)
                .map_err(|_| S2Error::Adapter("Invalid Koi route response".into()))?;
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
            ExposurePolicy::MeshHttps
        } else {
            ExposurePolicy::LocalOnly
        };
        let offer = |stable_id: &str, service: &str, kind: &str, project| OfferSpec {
            stable_id: stable_id.into(),
            generation: generation.clone(),
            service_name: service.into(),
            kind: kind.into(),
            host: host.clone(),
            address: "127.0.0.1".into(),
            port,
            locality: Locality::Loopback,
            network_scope: "loopback".into(),
            scheme: "http".into(),
            project,
            exposure,
            lifetime: Lifetime::Session,
            lease_ttl_ms: None,
            readiness: ReadinessMode::Reported,
            origin: "app".into(),
        };
        self.replace(vec![
            offer("s2-web", "s2", "_http._tcp", web_project),
            offer("s2-mcp", "s2-mcp", "_mcp._tcp", mcp_project),
        ])
    }

    fn replace(&self, offers: Vec<OfferSpec>) -> Result<(), S2Error> {
        let req = ReplaceOffersRequest {
            owner: KOI_OFFER_OWNER.into(),
            offers,
        };
        self.bridge
            .call(|c| async move { c.replace_offers(&req).await })
            .map(|_| ())
            .map_err(api_error)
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
        self.report(self.endpoint_reports(ready, detail))
    }

    fn endpoint_reports(&self, ready: bool, detail: &str) -> Vec<ReadinessReport> {
        ["s2-web", "s2-mcp"]
            .into_iter()
            .map(|id| ReadinessReport {
                endpoint_id: koi_wire::endpoint_id_for(KOI_OFFER_OWNER, id, "127.0.0.1", self.port),
                generation: format!("{}:{}", self.host, self.port),
                observer: "s2.endpoint".into(),
                kind: "http".into(),
                ok: ready,
                detail: detail.into(),
                ttl_ms: KOI_READINESS_TTL_MS,
            })
            .collect()
    }

    fn report(&self, reports: Vec<ReadinessReport>) -> Result<(), S2Error> {
        self.bridge
            .call(|c| async move {
                match c.report_readiness_batch(&reports).await {
                    Err(ClientError::Api { status: 404, .. }) => {
                        for report in &reports {
                            c.report_readiness(report).await?;
                        }
                        Ok(())
                    }
                    result => result.map(|_| ()),
                }
            })
            .map_err(api_error)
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
        let mut reports = self.endpoint_reports(true, &endpoint_detail);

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
        reports.push(ReadinessReport {
            observer: "s2.doctor".into(),
            kind: "doctor".into(),
            ok: doctor_ok,
            detail: doctor_detail,
            ..reports[0].clone()
        });
        self.report(reports)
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
            .call(|c| async move { c.request_bytes("DELETE", "/v1/routes/s2", None, None).await });
        let _ = self.replace(Vec::new());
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
struct KoiRoutePutRequest<'a> {
    prefix: &'a str,
    upstream: String,
    path: &'a str,
    loopback_only: bool,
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

fn is_machine_trust_invalid(row: &MachineRow) -> bool {
    !matches!(row.state.as_str(), "member" | "listed")
        || matches!(
            row.web_root_status.to_ascii_lowercase().as_str(),
            "revoked" | "expired"
        )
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

    let (time_part, offset_secs): (&str, i64) = if let Some(stripped) = time_tz
        .strip_suffix('Z')
        .or_else(|| time_tz.strip_suffix('z'))
    {
        (stripped, 0)
    } else if let Some(pos) = time_tz.rfind(['+', '-']) {
        let sign = if time_tz.as_bytes()[pos] == b'-' {
            -1
        } else {
            1
        };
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
        authenticated: bool,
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
                authenticated: false,
            };
        };
        let header_str = String::from_utf8_lossy(&buf[..pos]);
        let request_line = header_str.lines().next().unwrap_or_default();
        let mut parts = request_line.split_ascii_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let path = parts.next().unwrap_or_default().to_owned();
        let body = String::from_utf8_lossy(&buf[pos + 4..]).into_owned();
        let authenticated = header_str
            .lines()
            .any(|h| h.eq_ignore_ascii_case("authorization: Bearer synthetic-credential"));
        RecordedRequest {
            method,
            path,
            body,
            authenticated,
        }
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
    fn canonical_env_precedence_and_disablement() {
        let bridge = |vars: &[(&str, &str)]| {
            KoiBridge::configured(|k| {
                vars.iter()
                    .find(|(name, _)| k == *name)
                    .map(|(_, v)| OsString::from(v))
            })
        };
        for key in ["KOI_DISABLED", "S2_NO_KOI"] {
            for value in ["1", "TrUe"] {
                assert!(bridge(&[(key, value)]).client().is_none());
            }
        }
        let old = ("S2_KOI_URL", "http://127.0.0.1:1111");
        let new = ("KOI_URL", "http://127.0.0.1:2222");
        assert_eq!(bridge(&[]).url(), Some(DEFAULT_KOI_URL));
        assert_eq!(bridge(&[old]).url(), Some(old.1));
        assert_eq!(bridge(&[old, new]).url(), Some(new.1));
        assert!(
            bridge(&[
                ("KOI_URL", "http://example.invalid:5641"),
                ("KOI_TOKEN_FILE", "file")
            ])
            .client()
            .is_none()
        );
    }

    #[test]
    fn bearer_is_local_private_and_reloaded() {
        use std::fs;
        let server = MockKoiServer::start(|_| (200, "{}".into()));
        let path = std::env::temp_dir().join(format!(
            "s2-token-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let mut options = fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&path)
            .unwrap()
            .write_all(b"synthetic-credential\n")
            .unwrap();
        let bridge = KoiBridge::configured(|key| match key {
            "KOI_URL" => Some(server.url.clone().into()),
            "KOI_TOKEN_FILE" => Some(path.clone().into_os_string()),
            _ => None,
        });
        assert!(bridge.lan_snapshot().is_some());
        assert!(server.requests()[0].authenticated);
        assert!(!format!("{bridge:?}").contains("synthetic-credential"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let link = path.with_extension("link");
            symlink(&path, &link).unwrap();
            assert!(private_token(&link).is_none());
            fs::remove_file(link).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(bridge.client().is_none());
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(&path, "x".repeat(4097)).unwrap();
        assert!(bridge.lan_snapshot().is_none());
        fs::write(&path, "bad\r\nheader").unwrap();
        assert!(bridge.client().is_none());
        fs::remove_file(path).unwrap();
        assert!(bridge.client().is_none());
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn peer_inventory_is_authoritative_even_when_not_callable() {
        let server = MockKoiServer::start(|r| {
            match r.path.as_str(){
            "/v1/status"=>(200,r#"{"version":"2.1","api_version":"v1","revision":5,"counts":{},"attention_count":0,"uptime_ms":1}"#.into()),
            "/v1/peers/s2"=>(200,serde_json::json!({
                "prefix":"s2","local_machine":"desk","suffix":"internal","roster_stale":false,
                "coverage":{"state":"available"},"peers":[
                    {"machine_name":"desk","machine_key_id":"a".repeat(64),"fqdn":"s2.desk.internal","is_local":true,
                    "https_url":"https://s2.desk.internal","trust_state":"verified","member_callable":false},
                    {"machine_name":"node","machine_key_id":"b".repeat(64),"fqdn":"s2.node.internal","is_local":false,
                    "https_url":"https://s2.node.internal","trust_state":"verified","member_callable":true,"endpoint_ready":true},
                    {"machine_name":"busy","machine_key_id":"c".repeat(64),"fqdn":"s2.busy.internal","is_local":false,
                    "https_url":"https://s2.busy.internal","trust_state":"verified","member_callable":false,"endpoint_ready":false}
                ]}).to_string()),
            _=>(404,"{}".into())
        }
        });
        let bridge = KoiBridge::new(Some(server.url.clone()));
        let ctx = bridge.fetch_space_context().unwrap();
        assert_eq!(ctx.verified_identities["node"], "b".repeat(64));
        assert_eq!(ctx.mesh_s2_urls["node"], "https://s2.node.internal");
        assert!(ctx.verified_set.contains("busy") && !ctx.mesh_s2_urls.contains_key("busy"));
        assert!(!ctx.endpoint_readiness["busy"]);
        assert_eq!(bridge.local_member().unwrap().0, "s2.desk.internal");
        assert_eq!(
            crate::member::resolve_name(&bridge, "node").unwrap().1,
            "b".repeat(64)
        );
        for invalid in ["desk", "busy", "missing"] {
            assert!(crate::member::resolve_name(&bridge, invalid).is_err());
        }
        assert!(
            server
                .requests()
                .iter()
                .all(|r| !r.body.contains("machines") && !r.body.contains("evidence"))
        );
    }

    #[test]
    fn stale_membership_blocks_ambient_card_and_member_dial() {
        let server = MockKoiServer::start(|req| {
            match req.path.as_str() {
            "/v1/status" => (200, r#"{"version":"2.1","api_version":"v1","revision":5,"counts":{},"attention_count":0,"uptime_ms":1}"#.into()),
            "/v1/peers/s2" => (200, serde_json::json!({
                "prefix":"s2","local_machine":"desk","suffix":"internal","roster_stale":true,
                "coverage":{"state":"available"},"peers":[{
                    "machine_name":"node","machine_key_id":"b".repeat(64),
                    "fqdn":"s2.node.internal","is_local":false,
                    "https_url":"https://s2.node.internal","trust_state":"verified","member_callable":true
                }]
            }).to_string()),
            "/api/v1/s2?c=card" => (200,serde_json::to_string(&S2Response::Card(sample_card("node",0))).unwrap()),
            _ => (404,"{}".into()),
        }
        });
        let bridge = KoiBridge::new(Some(server.url.clone()));
        assert!(crate::member::resolve_name(&bridge, "node").is_err());
        let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![server.url.clone()])
            .with_koi_url(Some(server.url.clone()));
        let (cards, failures) = provider.discover_for_query("node").unwrap();
        assert!(cards.is_empty());
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].kind, s2_spec::FleetFailureKind::PolicyDenied);
    }

    #[test]
    fn legacy_dial_requires_404_and_rechecks_the_pin() {
        let server = MockKoiServer::start(|r| {
            match r.path.as_str() {
            "/v1/peers/s2" => (404, "{}".into()),
            "/v1/certmesh/https-info" => (200, serde_json::json!({
                "active": true,"machine_name":"desk","suffix":"internal",
                "mesh_routes":[{"prefix":"s2","machine":"node","url":"https://s2.node.internal"}]
            }).to_string()),
            "/v1/query" => (200, serde_json::json!({
                "revision":1,"coverage":{"state":"available"},
                "value":[{"name":"node","machine_key_id":"a".repeat(64),"state":"listed","is_local":false,
                    "duties":"","adopted_epoch":1,"adopted_number":1,"web_root_status":"ready"}]
            }).to_string()),
            _ => (403,"{}".into()),
        }
        });
        let bridge = KoiBridge::new(Some(server.url.clone()));
        let target = crate::member::resolve_name(&bridge, "node").unwrap();
        assert_eq!(target, ("s2.node.internal".into(), "a".repeat(64)));
        let requests = server.requests();
        assert_eq!(requests.len(), 4);
        let q: Value = serde_json::from_str(&requests[3].body).unwrap();
        assert_eq!(q["query"]["filter"]["value"], target.1);
    }

    #[test]
    fn denied_inventory_does_not_trigger_legacy_queries() {
        let server = MockKoiServer::start(|_| (403, "{}".into()));
        let bridge = KoiBridge::new(Some(server.url.clone()));
        assert!(bridge.local_member().is_none());
        assert!(crate::member::resolve_name(&bridge, "node").is_err());
        assert_eq!(server.requests().len(), 2);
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
            let row = serde_json::json!({"name":"node", "machine_key_id":key, "state":"listed","is_local":false,"duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1, "expired":key=="expired"});
            let rows = if key == "duplicate" {
                vec![row.clone(), row]
            } else {
                vec![row]
            };
            let state = if key == "stale" { "stale" } else { "available" };
            (200, serde_json::json!({"value":rows, "revision":1,"coverage":{"state":state,"reason":"test"}}).to_string())
        });
        let bridge = KoiBridge::new(Some(server.url.clone()));
        assert!(bridge.pinned_member("node", "member"));
        assert!(!bridge.pinned_member("wrong", "member"));
        for key in ["stale", "expired", "duplicate"] {
            assert!(!bridge.pinned_member("node", key));
        }
    }

    #[test]
    fn explain_correlates_without_a_space_or_route_listing() {
        let server = MockKoiServer::start(|r| {
            if r.method == "GET" && r.path == "/v1/explain/printing" {
                (200, r#"{"steps":[{"layer":"proxy","upstream":"127.0.0.1:8080","service":"Spooler","status":"failed","detail":"connection refused"},{"upstream":"192.0.2.1:9090"}]}"#.into())
            } else {
                (404, "{}".into())
            }
        });
        let fleet = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
            .with_koi_url(Some(server.url.clone()));
        let engine = s2_engine::S2Engine::with_fleet(Arc::new(s2_engine::FixtureAdapter), Arc::new(fleet));
        let result = engine.execute_str("explain printing").unwrap();
        let s2_engine::S2Response::Explain(report) = result else { panic!() };
        assert!(report.koi_connected);
        assert!(report.verdict.contains("Spooler") && report.verdict.contains("8080"));
        assert!(report.verdict.contains("1067") && !report.verdict.contains("9090"));
        assert_eq!(report.inspect_cmds[0], "s2 service Spooler");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.find("connection refused").unwrap() < json.find("s2.sockets").unwrap());
        assert!(json.contains("s2.services"));
    }

    #[test]
    fn koi_bridge_fetch_space_context_and_explain() {
        let server = MockKoiServer::start(|req| {
            match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (
                200,
                r#"{"api_version":"v1","counts":{"offers":49,"machines":3},"revision":779,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#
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
                        r#"{"value":[{"machine_key_id":"leo-desktop-01","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"LEO-DESKTOP-01","is_local":true,"state":"member"},
                            {"machine_key_id":"gpu-rig-02","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"gpu-rig-02","is_local":false,"state":"member"},
                            {"machine_key_id":"stone-coral-prairie","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"stone-coral-prairie","is_local":false,"state":"member"}],"revision":1,"coverage":{"state":"available"}}"#
                        .to_owned(),
                    ),
                    Some("mdns_records") => (
                        200,
                        r#"{"value":[{"record_id":"0","interface":"eth0","host":"node","network_scope":"lan","ttl_secs":60,"instance":"gpu-rig-02","service_type":"_s2._tcp.local","address":"192.168.1.180","port":7722},
                            {"record_id":"1","interface":"eth0","host":"node","network_scope":"lan","ttl_secs":60,"instance":"other-svc","service_type":"_http._tcp.local","address":"192.168.1.99","port":8080}],"revision":1,"coverage":{"state":"available"}}"#
                        .to_owned(),
                    ),
                    Some("offers") => (
                        200,
                        r#"{"value":[{"offer_id":"0","endpoint_id":"0","owner":"node","stable_id":"0","generation":"v1","address":"127.0.0.1","port":7722,"locality":"loopback","network_scope":"loopback","exposure":"local_only","lifetime":"session","readiness_mode":"reported","readiness_path":"","host":"leo-desktop-01","kind":"_http._tcp","project":"s2","service_name":"s2"},
                            {"offer_id":"1","endpoint_id":"1","owner":"node","stable_id":"1","generation":"v1","address":"127.0.0.1","port":7722,"locality":"loopback","network_scope":"loopback","exposure":"local_only","lifetime":"session","readiness_mode":"reported","readiness_path":"","host":"leo-desktop-01","kind":"_mcp._tcp","project":"s2","service_name":"s2-mcp"},
                            {"offer_id":"2","endpoint_id":"2","owner":"node","stable_id":"2","generation":"v1","address":"127.0.0.1","port":7722,"locality":"loopback","network_scope":"loopback","exposure":"local_only","lifetime":"session","readiness_mode":"reported","readiness_path":"","host":"stone-coral-prairie","kind":"_http._tcp","project":"koi","service_name":"koi"}],"revision":1,"coverage":{"state":"available"}}"#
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
        }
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

        let koi_server = MockKoiServer::start(|req| {
            match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#.to_owned()),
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
                        r#"{"value":[{"machine_key_id":"gpu-rig-02","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"GPU-Rig-02","is_local":false,"state":"member"}],"revision":1,"coverage":{"state":"available"}}"#
                            .to_owned(),
                    ),
                    _ => (200, r#"{"value":[],"revision":1,"coverage":{"state":"available"}}"#.to_owned()),
                }
            }
            ("GET", "/v1/explain/s2") => (
                200,
                r#"{"target":"s2","found":true,"verdict":"ok","steps":[]}"#.to_owned(),
            ),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        }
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
        let offline_provider =
            MdnsFleetProvider::with_config(Duration::ZERO, vec![peer1_server.url.clone()])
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
                    serde_json::json!({"version":"2.1","api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"instance_id":id.to_string()}).to_string(),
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
                    (200, r#"{"revision":1}"#.into())
                }
                ("PUT", "/v1/offers") | ("POST", "/v1/evidence/readiness/batch") => (200, r#"{"revision":1}"#.into()),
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
        let batches: Vec<Vec<Value>> = before
            .iter()
            .filter(|r| r.path == "/v1/evidence/readiness/batch")
            .map(|r| serde_json::from_str(&r.body).unwrap())
            .collect();
        assert_eq!(batches.len(), 6);
        for set in batches {
            assert_eq!(set.len(), 3);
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
        let server = MockKoiServer::start(|req| {
            match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0","instance_id":"running"}"#.to_owned()),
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
            ("PUT", "/v1/offers") => (200, r#"{"revision":1}"#.to_owned()),
            ("POST", "/v1/evidence/readiness") => (200, r#"{"revision":1}"#.to_owned()),
            ("DELETE", "/v1/routes/s2") => (204, String::new()),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        }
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
        assert_eq!(
            reqs.iter()
                .filter(|r| r.path == "/v1/evidence/readiness/batch")
                .count(),
            3
        );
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
        assert!(
            attention_detail.contains("attention"),
            "got: {attention_detail}"
        );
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
        assert!(
            KoiRegistrar::register(Some("http://127.0.0.1:1"), &healthy_card, 7722, 17722)
                .is_none()
        );
    }

    #[test]
    fn koi_registrar_decouples_endpoint_readiness_from_attention_and_indeterminate_health() {
        let server = MockKoiServer::start(|req| {
            match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#.to_owned()),
            ("PUT", "/v1/routes") => (200, r#"{"ok":true}"#.to_owned()),
            ("GET", "/v1/certmesh/https-info") => (200, r#"{"active":false}"#.to_owned()),
            ("PUT", "/v1/offers") => (200, r#"{"revision":1}"#.to_owned()),
            ("POST", "/v1/evidence/readiness") => (200, r#"{"revision":1}"#.to_owned()),
            ("DELETE", "/v1/routes/s2") => (204, String::new()),
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        }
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
        assert!(
            readiness_evs[1]["detail"]
                .as_str()
                .unwrap()
                .contains("attention")
        );

        assert_eq!(readiness_evs[2]["observer"], "s2.endpoint");
        assert_eq!(readiness_evs[2]["ok"], true);

        assert_eq!(readiness_evs[3]["observer"], "s2.doctor");
        assert_eq!(readiness_evs[3]["ok"], false);
        let indet_detail = readiness_evs[3]["detail"].as_str().unwrap();
        assert!(
            indet_detail.contains("indeterminate"),
            "got: {indet_detail}"
        );
        assert!(
            indet_detail.contains("coverage=partial"),
            "got: {indet_detail}"
        );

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
        let server = MockKoiServer::start(|req| {
            match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#.to_owned()),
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
                        r#"{"value":[{"machine_key_id":"mk_fresh","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"fresh-node","is_local":false,"state":"member","expires_at":"2030-01-01T00:00:00Z"},
                            {"machine_key_id":"mk_revoked","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"revoked-node","is_local":false,"state":"revoked"},
                            {"machine_key_id":"mk_exp","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"expired-cert-node","is_local":false,"state":"member","expires_at":"2024-06-01T00:00:00Z"},
                            {"machine_key_id":"mk_exproute","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"expired-route-node","is_local":false,"state":"member"}],"revision":1,"coverage":{"state":"available"}}"#
                        .to_owned(),
                    ),
                    Some("evidence") => (
                        200,
                        r#"{"value":[{"evidence_id":"0","subject_id":"endpoint","detail":"","network_scope":"loopback","generation":"fresh-node:7722","observer":"s2.endpoint","kind":"http","ok":true,"observed_at_ms":1760000000000,"expires_at_ms":1800000000000},
                            {"evidence_id":"1","subject_id":"endpoint","detail":"","network_scope":"loopback","generation":"expired-ev-node:7722","observer":"s2.endpoint","kind":"http","ok":true,"observed_at_ms":1700000000000,"expires_at_ms":1750000000000}],"revision":1,"coverage":{"state":"available"}}"#
                        .to_owned(),
                    ),
                    _ => (200, r#"{"value":[],"revision":1,"coverage":{"state":"available"}}"#.to_owned()),
                }
            }
            _ => (404, r#"{"error":"not found"}"#.to_owned()),
        }
        });

        let bridge = KoiBridge::new(Some(server.url.clone()));
        // Deterministic clock: 2026-06-01T00:00:00Z (~1_780_272_000_000 ms)
        let now_ms = 1_780_272_000_000_u64;
        let ctx = bridge
            .fetch_space_context_at(now_ms)
            .expect("space context should resolve");

        assert!(ctx.verified_set.contains("fresh-node"));
        assert_eq!(
            ctx.verified_identities
                .get("fresh-node")
                .map(String::as_str),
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
}
