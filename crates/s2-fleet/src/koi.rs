use crate::http_client::{self, ParsedPeerUrl};
use s2_engine::S2Error;
use s2_spec::{CardHealth, KoiPeerStub, KoiRouteInfo, KoiSpaceSummary, MachineCard};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Default local Koi HTTP control-plane URL when `S2_KOI_URL` is unset.
pub const DEFAULT_KOI_URL: &str = "http://127.0.0.1:5641";

const KOI_CONNECT_TIMEOUT: Duration = Duration::from_millis(150);
const KOI_READ_TIMEOUT: Duration = Duration::from_millis(2_500);
const KOI_ROUTE_PREFIX: &str = "s2";
const KOI_OFFER_OWNER: &str = "s2";
const KOI_READINESS_TTL_MS: u64 = 90_000;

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
    pub mesh_s2_urls: BTreeMap<String, String>,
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
    /// warm `_s2._tcp` mDNS records, local routes, MeshHttps S² URLs, and offer counts.
    ///
    /// Returns `None` immediately when Koi is disabled or unreachable.
    pub fn fetch_space_context(&self) -> Option<KoiSpaceContext> {
        let endpoint = self.endpoint.as_ref()?;
        let status = self.get_status()?;

        let https_info = self.get_https_info().unwrap_or_default();
        let machines = self.query_source::<KoiMachineRow>("machines").unwrap_or_default();
        let mdns_records = self
            .query_source::<KoiMdnsRecordRow>("mdns_records")
            .unwrap_or_default();
        let offers = self.query_source::<KoiOfferRow>("offers").unwrap_or_default();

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

        for mr in &https_info.mesh_routes {
            let m_lower = mr.machine.trim().to_ascii_lowercase();
            if m_lower.is_empty() {
                continue;
            }
            if mr.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX) && !mr.url.trim().is_empty() {
                mesh_s2_urls.insert(m_lower.clone(), mr.url.trim().to_owned());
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
            if m.state.eq_ignore_ascii_case("revoked") || m.state.eq_ignore_ascii_case("removed") {
                continue;
            }
            verified_by_lower
                .entry(trimmed_name.to_ascii_lowercase())
                .or_insert(m);
        }

        let mut verified_set: HashSet<String> = HashSet::with_capacity(verified_by_lower.len());
        let mut verified_machines: Vec<String> = Vec::with_capacity(verified_by_lower.len());
        let mut uninstrumented_machines: Vec<KoiPeerStub> = Vec::new();

        for (m_lower, row) in &verified_by_lower {
            let display_name = row.name.trim().to_owned();
            verified_set.insert(m_lower.clone());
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
            mesh_s2_urls,
        })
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

    fn get_https_info(&self) -> Option<KoiHttpsInfoResponse> {
        self.get_json("/v1/certmesh/https-info").ok()
    }

    fn query_source<T: DeserializeOwned>(&self, source: &str) -> Option<Vec<T>> {
        let resp: KoiQueryResponse<T> = self
            .post_json("/v1/query", &KoiQueryRequest { source })
            .ok()?;
        Some(resp.value)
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
    shut_down: AtomicBool,
}

impl KoiRegistrar {
    /// Opportunistically registers S² with a local Koi daemon.
    ///
    /// Uses [`KoiBridge::from_env`] when `koi_url` is `None`. Returns `None` silently if Koi
    /// is disabled or unreachable.
    pub fn register(koi_url: Option<&str>, card: &MachineCard, port: u16) -> Option<Self> {
        let bridge = match koi_url {
            Some(url) => KoiBridge::new(Some(url.to_owned())),
            None => KoiBridge::from_env(),
        };

        // Fast reachability probe: returns None silently in <2ms on loopback refusal.
        let _status = bridge.get_status()?;

        let route_req = KoiRoutePutRequest {
            prefix: KOI_ROUTE_PREFIX,
            upstream: format!("127.0.0.1:{port}"),
            path: "",
            loopback_only: false,
        };
        let route_resp = bridge.put_json::<_, Value>("/v1/routes", &route_req).ok();

        let https_info = bridge.get_https_info().unwrap_or_default();

        let host_raw = if !card.id.trim().is_empty() {
            card.id.trim()
        } else if !https_info.machine_name.trim().is_empty() {
            https_info.machine_name.trim()
        } else {
            "localhost"
        };
        let host = host_raw.to_ascii_lowercase();
        let generation = format!("{host}:{port}");

        let s2_https_url = extract_route_url(route_resp.as_ref())
            .or_else(|| {
                https_info
                    .routes
                    .iter()
                    .find(|r| {
                        r.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX)
                            && !r.url.trim().is_empty()
                    })
                    .map(|r| r.url.trim().to_owned())
            })
            .or_else(|| {
                if https_info.active
                    && !https_info.machine_name.trim().is_empty()
                    && !https_info.suffix.trim().is_empty()
                {
                    Some(format!(
                        "https://{}.{}.{}",
                        KOI_ROUTE_PREFIX,
                        https_info.machine_name.trim().to_ascii_lowercase(),
                        https_info.suffix.trim()
                    ))
                } else {
                    None
                }
            });

        let web_project = s2_https_url
            .clone()
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let mcp_project = format!("{}/mcp", web_project.trim_end_matches('/'));
        let exposure = if s2_https_url.is_some() {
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
                    &host,
                    port,
                    &generation,
                    &web_project,
                    exposure,
                ),
                build_offer_spec(
                    "s2-mcp",
                    "s2-mcp",
                    "_mcp._tcp",
                    &host,
                    port,
                    &generation,
                    &mcp_project,
                    exposure,
                ),
            ],
        };
        let _ = bridge.put_json::<_, Value>("/v1/offers", &offers_req);

        let registrar = Self {
            bridge,
            host,
            port,
            space_name: https_info.space_name.trim().to_owned(),
            s2_https_url,
            shut_down: AtomicBool::new(false),
        };
        registrar.update_health(card);
        Some(registrar)
    }

    /// Returns the MeshHttps URL published for S² (e.g. `https://s2.<machine>.<suffix>`), if any.
    pub fn s2_https_url(&self) -> Option<&str> {
        self.s2_https_url.as_deref()
    }

    /// Returns the Koi space name reported by certmesh (may be empty if certmesh is inactive).
    pub fn space_name(&self) -> &str {
        &self.space_name
    }

    /// Pushes current `s2.doctor` readiness evidence for the registered S² endpoint to Koi.
    pub fn update_health(&self, card: &MachineCard) {
        if self.shut_down.load(Ordering::Acquire) {
            return;
        }
        let ok = card.anomalies == 0 && card.health == CardHealth::Ok;
        let detail = if ok {
            format!(
                "{} healthy (0 anomalies, mode={})",
                card.id,
                card.mode.as_str()
            )
        } else {
            format!(
                "{} attention ({} anomalies, mode={})",
                card.id,
                card.anomalies,
                card.mode.as_str()
            )
        };
        let req = KoiReadinessEvidenceRequest {
            endpoint_id: format!("ep:s2:s2-web:127.0.0.1:{}", self.port),
            generation: format!("{}:{}", self.host, self.port),
            observer: "s2.doctor",
            kind: "doctor",
            ok,
            detail,
            ttl_ms: KOI_READINESS_TTL_MS,
        };
        let _ = self
            .bridge
            .post_json::<_, Value>("/v1/evidence/readiness", &req);
    }

    /// Removes the `s2` route and clears session offers on Koi (idempotent; also invoked on `Drop`).
    pub fn shutdown(&self) {
        if self.shut_down.swap(true, Ordering::AcqRel) {
            return;
        }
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
    version: String,
}

#[derive(Deserialize, Default)]
struct KoiHttpsInfoResponse {
    #[serde(default)]
    active: bool,
    #[serde(default)]
    space_name: String,
    #[serde(default)]
    suffix: String,
    #[serde(default)]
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
}

#[derive(Serialize)]
struct KoiQueryRequest<'a> {
    source: &'a str,
}

#[derive(Deserialize)]
struct KoiQueryResponse<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
}

#[derive(Deserialize, Default)]
struct KoiMachineRow {
    #[serde(default)]
    name: String,
    #[serde(default)]
    is_local: bool,
    #[serde(default)]
    state: String,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    ip: Option<String>,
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
            storage_buses: "nvme".to_owned(),
            caps: "dxgi_vram,win32_scm".to_owned(),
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
            if req.method == "GET" && req.path == "/api/this/card" {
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
            if req.method == "GET" && req.path == "/api/this/card" {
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
    fn koi_registrar_register_update_health_and_shutdown_lifecycle() {
        let server = MockKoiServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"version":"0.1.0-dev.0"}"#.to_owned()),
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
                            "upstream": "127.0.0.1:7722",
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
        let registrar = KoiRegistrar::register(Some(&server.url), &healthy_card, 7722)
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
        assert_eq!(put_route_json["upstream"], "127.0.0.1:7722");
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
        assert_eq!(offers_arr[0]["generation"], "leo-desktop-01:7722");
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
        assert_eq!(readiness_reqs.len(), 2);
        let first_ev: Value = serde_json::from_str(&readiness_reqs[0].body).unwrap();
        assert_eq!(first_ev["endpoint_id"], "ep:s2:s2-web:127.0.0.1:7722");
        assert_eq!(first_ev["generation"], "leo-desktop-01:7722");
        assert_eq!(first_ev["observer"], "s2.doctor");
        assert_eq!(first_ev["kind"], "doctor");
        assert_eq!(first_ev["ok"], true);
        assert_eq!(first_ev["ttl_ms"], 90_000);

        let second_ev: Value = serde_json::from_str(&readiness_reqs[1].body).unwrap();
        assert_eq!(second_ev["ok"], false);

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
        assert!(KoiRegistrar::register(Some("http://127.0.0.1:1"), &healthy_card, 7722).is_none());
    }
}
