#![forbid(unsafe_code)]

pub mod advertise;
pub mod http_client;
pub mod koi;

pub use advertise::MdnsAdvertiser;
pub use koi::{KoiBridge, KoiRegistrar};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use s2_engine::{FleetProvider, S2Error, S2Response};
use s2_spec::{CardTrust, KoiSpaceSummary, MachineCard};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

/// Canonical mDNS service type advertised and browsed by S² LAN nodes.
pub const S2_MDNS_SERVICE_TYPE: &str = "_s2._tcp.local.";

/// Default mDNS browse window in milliseconds when `S2_MDNS_TIMEOUT_MS` is unset.
pub const DEFAULT_MDNS_TIMEOUT_MS: u64 = 500;

const STATIC_CARD_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const STATIC_CARD_READ_TIMEOUT: Duration = Duration::from_secs(2);
const REMOTE_EXEC_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const REMOTE_EXEC_READ_TIMEOUT: Duration = Duration::from_secs(6);
const DAEMON_SHUTDOWN_WAIT: Duration = Duration::from_millis(200);

/// mDNS (`_s2._tcp.local.`) Gear-1 peer discovery + lightweight HTTP/1.1 Gear-2 execution provider.
#[derive(Clone, Debug)]
pub struct MdnsFleetProvider {
    browse_timeout: Duration,
    static_peers: Vec<String>,
    koi: KoiBridge,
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
        Self {
            browse_timeout,
            static_peers,
            koi: KoiBridge::from_env(),
        }
    }

    /// Overrides the opportunistic Koi runtime bridge URL (`None` disables Koi probing).
    pub fn with_koi_url(mut self, url: Option<String>) -> Self {
        self.koi = KoiBridge::new(url);
        self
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
struct ExecRequest<'a> {
    cmd: &'a str,
}

impl FleetProvider for MdnsFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        let mut cards: BTreeMap<String, MachineCard> = BTreeMap::new();
        let mut seen_endpoints: HashSet<(String, u16)> = HashSet::new();

        // Gear-1: bounded zero-TCP mDNS browse over `_s2._tcp.local.`.
        if !self.browse_timeout.is_zero() {
            browse_mdns_cards(self.browse_timeout, &mut cards, &mut seen_endpoints);
        }

        // Fallback: query any explicitly configured static peers not yet discovered via mDNS.
        for raw_url in &self.static_peers {
            let Ok(parsed) = http_client::parse_peer_url(raw_url) else {
                continue;
            };
            let endpoint_key = (parsed.host.to_ascii_lowercase(), parsed.port);
            if seen_endpoints.contains(&endpoint_key) {
                continue;
            }

            let card_path = format!("{}/api/this/card", parsed.base_path);
            let Ok(resp) = http_client::http_get_json::<S2Response>(
                &parsed.host,
                parsed.port,
                &card_path,
                STATIC_CARD_CONNECT_TIMEOUT,
                STATIC_CARD_READ_TIMEOUT,
            ) else {
                continue;
            };

            if let S2Response::Card(mut card) = resp {
                card.address = parsed.host;
                card.port = u64::from(parsed.port);
                let key = card.id.to_ascii_lowercase();
                seen_endpoints.insert(endpoint_key);
                cards.entry(key).or_insert(card);
            }
        }

        if let Some(ctx) = self.koi.fetch_space_context() {
            for card in cards.values_mut() {
                let key = card.id.to_ascii_lowercase();
                if ctx.verified_set.contains(&key) {
                    card.trust = CardTrust::Verified;
                } else {
                    card.trust = CardTrust::Ambient;
                }
                if let Some(https_url) = ctx.mesh_s2_urls.get(&key) {
                    card.https_url = https_url.clone();
                }
            }
        }

        Ok(cards.into_values().collect())
    }

    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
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

        http_client::http_post_json(
            host,
            port,
            "/api/exec",
            &ExecRequest { cmd },
            REMOTE_EXEC_CONNECT_TIMEOUT,
            REMOTE_EXEC_READ_TIMEOUT,
        )
    }

    fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
        self.koi.fetch_space_context().map(|ctx| ctx.summary)
    }

    fn koi_explain(&self, target: &str) -> Option<serde_json::Value> {
        self.koi.explain(target)
    }
}

fn browse_mdns_cards(
    browse_timeout: Duration,
    cards: &mut BTreeMap<String, MachineCard>,
    seen_endpoints: &mut HashSet<(String, u16)>,
) {
    let Ok(daemon) = ServiceDaemon::new() else {
        // Gracefully tolerate mDNS bind failures in restricted sandboxes.
        return;
    };

    let Ok(receiver) = daemon.browse(S2_MDNS_SERVICE_TYPE) else {
        if let Ok(rx) = daemon.shutdown() {
            let _ = rx.recv_timeout(DAEMON_SHUTDOWN_WAIT);
        }
        return;
    };

    let deadline = Instant::now() + browse_timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        match receiver.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                if let Some(card) = service_info_to_card(&info) {
                    let key = card.id.to_ascii_lowercase();
                    if let Ok(port_u16) = u16::try_from(card.port) {
                        seen_endpoints.insert((card.address.to_ascii_lowercase(), port_u16));
                    }
                    // Never allow a later IPv6-only resolution to overwrite a reachable IPv4 address.
                    let preserve_existing_v4 = cards.get(&key).is_some_and(|existing| {
                        existing.address.parse::<Ipv4Addr>().is_ok()
                            && card.address.parse::<Ipv4Addr>().is_err()
                    });
                    if !preserve_existing_v4 {
                        cards.insert(key, card);
                    }
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    let _ = daemon.stop_browse(S2_MDNS_SERVICE_TYPE);
    if let Ok(rx) = daemon.shutdown() {
        let _ = rx.recv_timeout(DAEMON_SHUTDOWN_WAIT);
    }
}

fn service_info_to_card(info: &ServiceInfo) -> Option<MachineCard> {
    let instance_id = extract_instance_id(info.get_fullname(), info.get_type());
    let mut addr_str = select_preferred_address(info)?;
    let txt_pairs: Vec<(String, String)> = info
        .get_properties()
        .iter()
        .map(|prop| (prop.key().to_owned(), prop.val_str().to_owned()))
        .collect();

    // If mDNS resolved only an IPv6 address (e.g., FreeBSD `udp6 *:5353` fallback when another
    // daemon owns `udp4 *:5353`), prefer a valid non-loopback `ip4` TXT hint when advertised.
    if addr_str.parse::<Ipv4Addr>().is_err()
        && let Some((_, ip4_raw)) = txt_pairs.iter().find(|(k, _)| k == "ip4")
        && let Ok(v4) = ip4_raw.trim().parse::<Ipv4Addr>()
        && !v4.is_loopback()
        && !v4.is_unspecified()
        && !v4.is_link_local()
    {
        addr_str = v4.to_string();
    }

    MachineCard::from_mdns_txt(&instance_id, &addr_str, u64::from(info.get_port()), &txt_pairs)
}

fn extract_instance_id(fullname: &str, service_type: &str) -> String {
    let lower_full = fullname.to_ascii_lowercase();
    for candidate in [service_type, S2_MDNS_SERVICE_TYPE] {
        let suffix = format!(".{}", candidate.to_ascii_lowercase());
        if lower_full.ends_with(&suffix) && fullname.len() > suffix.len() {
            let end = fullname.len() - suffix.len();
            return fullname[..end].trim().to_owned();
        }
    }

    fullname
        .split('.')
        .next()
        .unwrap_or(fullname)
        .trim()
        .to_owned()
}

fn select_preferred_address(info: &ServiceInfo) -> Option<String> {
    let mut v4s: Vec<Ipv4Addr> = info.get_addresses_v4().into_iter().copied().collect();
    v4s.sort();

    // Prefer typical physical LAN RFC1918 subnets (192.168.x.x / 10.x.x.x) over
    // 172.16-31.x.x virtual WSL2/Hyper-V/Docker bridge interfaces.
    if let Some(ip) = v4s.iter().find(|ip| {
        let octets = ip.octets();
        (octets[0] == 192 && octets[1] == 168) || octets[0] == 10
    }) {
        return Some(ip.to_string());
    }

    if let Some(ip) = v4s
        .iter()
        .find(|ip| !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified())
    {
        return Some(ip.to_string());
    }
    if let Some(ip) = v4s
        .iter()
        .find(|ip| !ip.is_loopback() && !ip.is_unspecified())
    {
        return Some(ip.to_string());
    }
    if let Some(ip) = v4s.first() {
        return Some(ip.to_string());
    }

    let mut all_ips: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
    all_ips.sort();
    if let Some(ip) = all_ips
        .iter()
        .find(|ip| !ip.is_loopback() && !ip.is_unspecified())
    {
        return Some(ip.to_string());
    }
    all_ips.first().map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::{CardHealth, CardMode};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn sample_card(id: &str, anomalies: u64) -> MachineCard {
        MachineCard {
            id: id.to_owned(),
            address: "0.0.0.0".to_owned(),
            port: 0,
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
            trust: s2_spec::CardTrust::Ambient,
            https_url: String::new(),
        }
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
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
                        let content_len = headers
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
                        expected_total = Some(body_start + content_len);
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
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn fleet_provider_discovers_static_peer_and_executes_remote_cmd() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock peer");
        let port = listener.local_addr().expect("peer addr").port();
        let mock_card = sample_card("mock-peer-alpha", 0);
        let card_for_server = mock_card.clone();

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept request");
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let req = read_http_request(&mut stream);

                let (status_line, body_bytes) = if req.starts_with("GET /api/this/card ") {
                    (
                        "HTTP/1.1 200 OK",
                        serde_json::to_vec(&S2Response::Card(card_for_server.clone())).unwrap(),
                    )
                } else if req.starts_with("POST /api/exec ") {
                    assert!(
                        req.contains("\"cmd\":\"this memory count\""),
                        "unexpected exec payload: {req}"
                    );
                    (
                        "HTTP/1.1 200 OK",
                        serde_json::to_vec(&S2Response::ScalarCount {
                            domain: "memory".to_owned(),
                            count: 3,
                        })
                        .unwrap(),
                    )
                } else {
                    (
                        "HTTP/1.1 404 Not Found",
                        br#"{"error":"unknown endpoint"}"#.to_vec(),
                    )
                };

                let mut raw = format!(
                    "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body_bytes.len()
                )
                .into_bytes();
                raw.extend_from_slice(&body_bytes);
                stream.write_all(&raw).expect("write mock response");
                let _ = stream.flush();
            }
        });

        let mock_url = format!("http://127.0.0.1:{port}");
        let provider = MdnsFleetProvider::with_config(Duration::from_millis(50), vec![mock_url]);

        let cards = provider
            .discover_cards()
            .expect("discover_cards should succeed");
        let peer = cards
            .iter()
            .find(|c| c.id == "mock-peer-alpha")
            .expect("static mock peer card must be discovered");
        assert_eq!(peer.address, "127.0.0.1");
        assert_eq!(peer.port, u64::from(port));
        assert_eq!(peer.vram_mb, 24_576);

        let exec_resp = provider
            .remote_exec(peer, "this memory count")
            .expect("remote_exec should succeed");
        assert_eq!(
            exec_resp,
            S2Response::ScalarCount {
                domain: "memory".to_owned(),
                count: 3,
            }
        );

        server.join().expect("mock peer thread");
    }

    #[test]
    fn mdns_advertiser_start_update_shutdown_lifecycle() {
        let initial_card = sample_card("s2-unit-test-host", 0);
        match MdnsAdvertiser::start(&initial_card, 17722) {
            Ok(mut adv) => {
                assert_eq!(adv.port(), 17722);
                assert_eq!(
                    adv.fullname(),
                    format!("s2-unit-test-host.{S2_MDNS_SERVICE_TYPE}")
                );

                let updated_card = sample_card("s2-unit-test-host", 2);
                adv.update(&updated_card)
                    .expect("updating advertised TXT properties should succeed");

                adv.shutdown();
            }
            Err(err) => {
                // In restricted CI/sandbox environments without UDP multicast support,
                // tolerate bind errors gracefully while ensuring error is structured.
                assert!(!err.to_string().is_empty());
            }
        }
    }

    #[test]
    fn extract_instance_id_strips_service_suffix() {
        assert_eq!(
            extract_instance_id("node-zero._s2._tcp.local.", S2_MDNS_SERVICE_TYPE),
            "node-zero"
        );
        assert_eq!(
            extract_instance_id("GPU-Rig-01._S2._TCP.LOCAL.", S2_MDNS_SERVICE_TYPE),
            "GPU-Rig-01"
        );
    }

    #[test]
    fn ipv6_only_service_info_uses_txt_ip4_hint() {
        let mut props: std::collections::HashMap<String, String> =
            sample_card("bsd-box", 0).to_mdns_txt().into_iter().collect();
        props.insert("ip4".to_owned(), "192.0.2.42".to_owned());

        let info = ServiceInfo::new(
            S2_MDNS_SERVICE_TYPE,
            "bsd-box",
            "bsd-box.local.",
            "fd1c:be13:d3b9:651c::1",
            7722,
            props,
        )
        .expect("ipv6 service info");

        let card = service_info_to_card(&info).expect("resolved card");
        assert_eq!(card.id, "bsd-box");
        assert_eq!(card.address, "192.0.2.42");
        assert_eq!(card.port, 7722);
    }
}
