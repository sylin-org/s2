use crate::http_client;
use koi_wire::{
    Answer, ClientError, ClientTimeouts, Coverage, DaemonStatus, EvidenceRow, ExposurePolicy,
    KoiClient, Lifetime, Locality, MachineRow, MdnsRecordRow, MeshPeerRow, OfferRow, OfferSpec,
    PeersResponse, QueryRequest, ReadinessMode, ReadinessReport, ReplaceOffersRequest, Source,
    TrustState, member::valid_key_id,
};
/// Construct the predicate in the Koi wire schema. Koi owns its embedded
/// query type independently of the LinqR version used by the S2 engine.
pub fn filtered_rows(source: Source, field: &str, value: Value) -> Option<QueryRequest> {
    let mut request = QueryRequest::rows(source);
    request.query.filter = Some(
        serde_json::from_value(serde_json::json!({"field":field,"op":"eq","value":value})).ok()?,
    );
    Some(request)
}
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

mod registration;
#[cfg(test)]
mod tests;
mod trust;
pub use registration::KoiRegistrar;
pub use trust::{PeerSignals, TransportAssurance};
use trust::{
    extract_generation_host, is_machine_trust_invalid, is_route_expired, parse_expiry_unix_secs,
};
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
    /// Only current, validated inventory rows can bind a one-shot call.
    pub(crate) inventory_backed: bool,
    pub(crate) callable: BTreeMap<String, String>,
    pub(crate) local_endpoint: Option<std::net::SocketAddr>,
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

pub(crate) fn label(name: &str) -> String {
    if name.trim().is_empty() {
        String::new()
    } else {
        koi_wire::sanitize_dns_label(name)
    }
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
    let file = options
        .open(path)
        .map_err(|e| eprintln!("KOI_TOKEN_FILE cannot be opened: {e}"))
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o037 != 0 {
            eprintln!("KOI_TOKEN_FILE rejected. Require mode 0600 or 0640 with a trusted group.");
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
    fn call<T: Send, F: Future<Output = Result<T, ClientError>> + Send>(
        &self,
        op: impl FnOnce(KoiClient) -> F + Send,
    ) -> Result<T, ClientError> {
        let client = self
            .client()
            .ok_or_else(|| ClientError::InvalidRequest("Koi client unavailable".into()))?;
        s2_engine::schedule::wait(op(client))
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
        self.checked_context(now_unix_ms).ok().flatten()
    }

    pub(crate) fn query_context(&self) -> Result<KoiSpaceContext, S2Error> {
        self.checked_context(current_unix_ms())?
            .ok_or_else(|| S2Error::Adapter("Koi status unavailable".into()))
    }

    pub(crate) fn discovery_context(&self) -> Result<Option<KoiSpaceContext>, S2Error> {
        self.checked_context(current_unix_ms())
    }

    fn checked_context(&self, now_unix_ms: u64) -> Result<Option<KoiSpaceContext>, S2Error> {
        // Standalone mDNS remains available when no daemon answers. Once a
        // daemon answers, a failed inventory cannot authorize ambient fallback.
        let Some(endpoint) = self.endpoint.as_ref() else {
            return Ok(None);
        };
        let Some(status) = self.get_status() else {
            return Ok(None);
        };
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
        let inventory = self.inventory().map_err(|e| {
            S2Error::Adapter(format!(
                "Koi peer inventory unavailable or invalid ({})",
                api_error(e)
            ))
        })?;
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
        let machine_name = label(&machine_name);
        let machine_name_lower = machine_name.clone();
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
            let m_lower = label(&mr.machine);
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
                let inst = label(&rec.instance);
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
        let mut callable = BTreeMap::new();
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
                    callable.insert(key.clone(), peer.fqdn);
                    mesh_s2_urls.insert(key.clone(), peer.https_url);
                }
                members.insert(key, (peer.machine_name, peer.machine_key_id, peer.is_local));
            }
            Some(count)
        } else {
            for m in machines.into_iter().flatten() {
                let key = label(&m.name);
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

        let local_endpoint = offers
            .iter()
            .find(|o| o.owner == KOI_OFFER_OWNER && o.stable_id == "s2-web")
            .and_then(|o| {
                let port = o.generation.rsplit_once(':')?.1.parse().ok()?;
                Some(std::net::SocketAddr::new(
                    https_info.lan_ip.as_ref()?.parse().ok()?,
                    port,
                ))
            });
        Ok(Some(KoiSpaceContext {
            inventory_backed: !legacy,
            callable,
            local_endpoint,
            summary,
            verified_set,
            verified_identities,
            expired_or_revoked_set,
            remote_route_count,
            mesh_s2_urls,
            endpoint_readiness,
            roster_stale,
        }))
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
        let limit = if filter.is_some() { 2 } else { 256 };
        let mut req = match filter {
            Some((field, value)) => filtered_rows(Source::Machines, field, value)?,
            None => QueryRequest::rows(Source::Machines),
        };
        req.query.take = Some(limit);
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
    #[cfg(windows)]
    pub(super) fn broker_port(&self) -> Option<u16> {
        let offers = self.rows::<OfferRow>(Source::Offers)?;
        let mut matches = offers.iter().filter(|o| {
            o.owner == KOI_OFFER_OWNER
                && o.stable_id == "s2-web"
                && o.address == "127.0.0.1"
                && o.port != 0
        });
        let port = matches
            .next()?
            .generation
            .rsplit_once(':')?
            .1
            .parse::<u16>()
            .ok()?;
        matches.next().is_none().then_some(port)
    }
    fn get_https_info(&self) -> Option<KoiHttpsInfoResponse> {
        self.get_json("/v1/certmesh/https-info").ok()
    }

    /// No user-provided name or network destination. Old daemons retain
    /// their normal reconciliation schedule if the hint is unsupported.
    pub(crate) fn invalidate_local(&self, change: s2_engine::MachineChange) {
        if !self.endpoint.as_ref().is_some_and(|ep| ep.local) {
            return;
        }
        let s2_engine::MachineChange::Hostname = change else {
            return;
        };
        let _ = self.call(|c| async move {
            c.request_bytes(
                "POST",
                "/v1/machine/invalidate",
                Some(br#"{"kind":"hostname"}"#.to_vec()),
                None,
            )
            .await
        });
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
    lan_ip: Option<String>,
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
