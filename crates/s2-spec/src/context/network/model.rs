use linqr::prelude::*;
use serde::{Deserialize, Serialize};

// ============================================================================
// 6. LISTENING & ACTIVE SOCKETS (Archetype: Topology & Bindings — `.exposure`)
// ============================================================================

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocketProto {
    tcp,
    udp,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocketState {
    listen,
    established,
    bound,
    other,
}

#[allow(non_camel_case_types)]
#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExposureScope {
    loopback,
    lan,
    wildcard,
    public,
}

#[derive(Clone, Debug)]
pub struct RawSocketAtom {
    pub protocol: SocketProto,
    pub local_addr: String,
    pub port: u64,
    pub state: SocketState,
    pub pid: Option<u64>,
    pub process_name: String,
}

#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketBinding {
    pub id: String,
    pub protocol: SocketProto,
    pub local_addr: String,
    pub port: u64,
    pub state: SocketState,
    pub pid: Option<u64>,
    pub process_name: String,
    /// Synthetic Stage-2 network reachability classification (`loopback`, `lan`, `wildcard`, `public`).
    pub exposure: ExposureScope,
}

impl SocketBinding {
    pub fn from_atom(atom: RawSocketAtom) -> Self {
        let exposure = classify_ip_exposure(&atom.local_addr);
        let id = format!(
            "{:?}-{}:{}-{}",
            atom.protocol,
            atom.local_addr,
            atom.port,
            atom.pid
                .map_or_else(|| "unpriv".to_owned(), |p| p.to_string())
        );
        Self {
            id,
            protocol: atom.protocol,
            local_addr: atom.local_addr,
            port: atom.port,
            state: atom.state,
            pid: atom.pid,
            process_name: atom.process_name,
            exposure,
        }
    }
}

#[rules]
impl SocketBinding {
    /// Sensitive database, management, and RPC ports should not bind wildcard (`0.0.0.0` / `::`) unintentionally.
    #[should("SENSITIVE_PORT_EXPOSURE")]
    pub fn safe_sensitive_exposure(&self) -> bool {
        let sensitive = matches!(
            self.port,
            2375 | 3306 | 3389 | 5432 | 5900 | 6379 | 9200 | 11211 | 27017
        );
        !(sensitive
            && matches!(
                self.exposure,
                ExposureScope::wildcard | ExposureScope::public
            ))
    }
}

pub fn classify_ip_exposure(addr: &str) -> ExposureScope {
    let trimmed = addr.trim().trim_matches(['[', ']']);
    if trimmed == "0.0.0.0" || trimmed == "::" || trimmed == "*" {
        return ExposureScope::wildcard;
    }
    if trimmed == "127.0.0.1"
        || trimmed == "::1"
        || trimmed.starts_with("127.")
        || trimmed.eq_ignore_ascii_case("localhost")
    {
        return ExposureScope::loopback;
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                if v4.is_unspecified() {
                    ExposureScope::wildcard
                } else if v4.is_loopback() {
                    ExposureScope::loopback
                } else if v4.is_private() || v4.is_link_local() {
                    ExposureScope::lan
                } else {
                    ExposureScope::public
                }
            }
            std::net::IpAddr::V6(v6) => {
                if v6.is_unspecified() {
                    ExposureScope::wildcard
                } else if v6.is_loopback() {
                    ExposureScope::loopback
                } else if (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                {
                    ExposureScope::lan
                } else {
                    ExposureScope::public
                }
            }
        };
    }
    ExposureScope::lan
}

// ============================================================================
// 11. KOI HORIZONTAL CONTEXT & FULL-STACK EXPLAIN (`explain`)
// ============================================================================

/// Lightweight peer stub for machines known to Koi Certmesh that do not yet expose S².
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KoiPeerStub {
    pub name: String,
    pub address: String,
    pub koi_url: String,
}

/// Local reverse-proxy / MeshHttps route published by Koi on this host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KoiRouteInfo {
    pub prefix: String,
    pub fqdn: String,
    pub url: String,
    pub upstream: String,
    pub source: String,
    pub loopback_only: bool,
}

/// Horizontal space summary discovered opportunistically from a local Koi daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KoiSpaceSummary {
    pub connected: bool,
    pub koi_url: String,
    #[serde(default)]
    pub koi_version: String,
    #[serde(default)]
    pub space_name: String,
    #[serde(default)]
    pub suffix: String,
    #[serde(default)]
    pub machine_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s2_https_url: Option<String>,
    #[serde(default)]
    pub verified_machines: Vec<String>,
    #[serde(default)]
    pub uninstrumented_machines: Vec<KoiPeerStub>,
    #[serde(default)]
    pub local_routes: Vec<KoiRouteInfo>,
    #[serde(default)]
    pub local_offers_count: usize,
}

/// Single diagnostic trace step along either the horizontal (Koi) or vertical (S²) axis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainStep {
    pub axis: String,
    pub layer: String,
    pub status: String,
    pub detail: String,
}

/// Full-stack horizontal (Koi) + vertical (S²) explanation report for a target service or route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainReport {
    pub target: String,
    pub koi_connected: bool,
    pub verdict: String,
    pub steps: Vec<ExplainStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inspect_cmds: Vec<String>,
}
