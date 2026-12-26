//! Koi owns the authenticated network connection. This client never dials
//! a peer address and waits for an exact, target-bound ACK before sending HTTP.
use super::{KoiBridge, S2Response, http_client};
use koi_wire::{Coverage, TrustState, member, sanitize_dns_label};
use s2_spec::FleetFailureKind;
use std::{io, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

type Failure = (FleetFailureKind, String);

pub(super) fn authority(name: &str, suffix: &str) -> Option<String> {
    let fqdn = format!(
        "s2.{}.{}",
        sanitize_dns_label(name),
        suffix.to_ascii_lowercase()
    );
    member::valid_name(&fqdn).then_some(fqdn)
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

/// The workload evaluator requests unmodified detail rows for exactly these domains.
#[cfg(any(windows, test))]
pub fn workload_read(query: &s2_spec::VersionedWireQuery) -> bool {
    if query.version == s2_spec::RESOURCE_QUERY_PROTOCOL_VERSION && query.point_key.is_none() {
        return matches!(
            query.domain.as_str(),
            "system.metric.inventory"
                | "system.power.battery"
                | "system.power.battery.inventory"
                | "system.condition.inventory"
                | "system.thermal.readings"
                | "system.package.suggestion.inventory"
                | "system.diagnostics"
                | "system.power.readiness"
                | "system.power.history"
                | "system.power.inhibitors"
                | "system.power.coverage"
        );
    }
    matches!(query.domain.as_str(), "memory" | "storage")
        && *query == s2_spec::VersionedWireQuery::new(&query.domain, None, Default::default(), true)
}

#[test]
fn broker_limits_workload_reads_to_evaluator_shapes() {
    for domain in ["memory", "storage", "packages", "services"] {
        let mut q = s2_spec::VersionedWireQuery::new(domain, None, Default::default(), true);
        assert_eq!(workload_read(&q), matches!(domain, "memory" | "storage"));
        q.point_key = Some("other".into());
        assert!(!workload_read(&q));
    }
}

/// Accept only a single parsed, read-only suggestions or telemetry query. Rebuild the JSON
/// envelope before forwarding it through the Windows standard-user broker.
#[cfg(any(windows, test))]
pub fn suggestion_read(body: &[u8]) -> Option<Vec<u8>> {
    #[derive(serde::Deserialize, serde::Serialize)]
    #[serde(deny_unknown_fields)]
    struct Read {
        cmd: String,
    }
    if body.len() > 8192 {
        return None;
    }
    let request: Read = serde_json::from_slice(body).ok()?;
    if request.cmd.contains([';', '\n', '\r', '\0']) {
        return None;
    }
    match s2_engine::parse_command_str(&request.cmd).ok()? {
        s2_engine::S2Command::NamespaceGet {
            path,
            output_format: None,
            mime_hint: None,
            capture_opts: None,
            ..
        } if (path.collection.as_deref() == Some("system.conditions")
            && path.item_key.is_some())
            || matches!(
                path.canonical.as_str(),
                "system.condition.inventory"
                    | "system.package.suggestion.inventory"
                    | "system.thermal.readings"
            )
            || path.canonical == "system.power.battery"
            || path.canonical.starts_with("system.power.battery.")
                && s2_spec::manifest::resolve(&path).is_some()
            || path.collection.as_deref() == Some("system.power.battery")
                && s2_spec::manifest::resolve(&path).is_some()
            || matches!(
                path.canonical.as_str(),
                "system.conditions"
                    | "system.packages.suggestions"
                    | "system.power.telemetry"
                    | "system.power.batteries"
                    | "system.power.thermal"
                    | "system.power.coverage"
                    | "system.power.inhibitors"
                    | "system.power.history"
                    | "system.power.readiness"
                    | "system.diagnostics"
            ) && path.item_key.is_none() =>
        {
            serde_json::to_vec(&request).ok()
        }
        _ => None,
    }
}

#[test]
fn broker_admits_only_supported_read_collections() {
    for (cmd, allowed) in [
        ("conditions where severity=warning select id,state", true),
        ("conditions/thermal.pressure --details", true),
        ("conditions; run power.suspend", false),
        ("run conditions", false),
        ("power.telemetry select source", true),
        ("power.coverage select capability,state", true),
        ("power.thermal select temperature_c", true),
        ("power.batteries select health_percent", true),
        ("run power.batteries", false),
        ("battery.inventory select charge", true),
        ("battery.present", true),
        ("recording.inventory", false),
        ("battery.missing", false),
        ("battery/pack-0.charge", true),
        ("power.inhibitors where effect=delay", true),
        ("power.history take 5", true),
        ("power.readiness select sleep,wake,workload", true),
        ("power.readiness; run power.suspend", false),
        ("run power.readiness", false),
        ("power.history; run power.reboot", false),
        ("diagnostics where category=storage", true),
        ("run power.suspend", false),
        ("diagnostics; run power.shutdown", false),
        ("packages.suggestions where category=media select id", true),
        ("packages.suggestions; run packages.install foo", false),
        ("run packages.suggestions.install --dry-run", false),
        ("run packages.suggestions.install", false),
        ("lan/all packages.suggestions", false),
        ("packages", false),
    ] {
        let body = serde_json::to_vec(&serde_json::json!({"cmd": cmd})).unwrap();
        assert_eq!(suggestion_read(&body).is_some(), allowed, "{cmd}");
    }
    assert!(suggestion_read(br#"{"cmd":"packages.suggestions","other":1}"#).is_none());
}

#[cfg(unix)]
async fn dial(
    fqdn: &str,
    pin: &str,
) -> io::Result<impl AsyncRead + AsyncWrite + Unpin + Send + use<>> {
    member::dial_member(fqdn, pin).await
}

#[cfg(windows)]
async fn dial(
    fqdn: &str,
    pin: &str,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    member::dial_with(fqdn, pin, s2_adapter_windows::koi_pipe::open).await
}

async fn exchange(
    fqdn: &str,
    pin: &str,
    body: &[u8],
    connect_timeout: Duration,
    read_timeout: Duration,
) -> io::Result<Vec<u8>> {
    #[cfg(unix)]
    let stream = tokio::time::timeout(connect_timeout, dial(fqdn, pin)).await??;
    #[cfg(windows)]
    let stream = {
        let opened =
            tokio::time::timeout(connect_timeout, s2_adapter_windows::koi_pipe::open()).await?;
        // Only a denied open (before a Koi request exists) can use the broker.
        // Never retry a failed handshake, failed proof or transmitted query.
        if opened.as_ref().is_err_and(|e| e.raw_os_error() == Some(5))
            && (body == br#"{"cmd":"card"}"#
                || suggestion_read(body).is_some()
                || serde_json::from_slice::<s2_spec::VersionedWireQuery>(body)
                    .is_ok_and(|q| q.domain == "metrics" || workload_read(&q)))
        {
            let name = fqdn.split('.').nth(1).ok_or_else(denied)?;
            let local = tokio::time::timeout(
                connect_timeout,
                tokio::net::TcpStream::connect("127.0.0.1:7722"),
            )
            .await??;
            if !s2_adapter_windows::local_relay::verified(local.local_addr()?) {
                return Err(denied());
            }
            let path = format!("/api/v1/member/{name}/metrics/{pin}");
            return request(local, "127.0.0.1:7722", &path, body, read_timeout).await;
        }
        let mut stream = opened?;
        tokio::time::timeout(connect_timeout, member::connect_on(&mut stream, fqdn, pin)).await??;
        stream
    };
    request(stream, fqdn, "/api/v1/s2", body, read_timeout).await
}

async fn request(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    fqdn: &str,
    path: &str,
    body: &[u8],
    read_timeout: Duration,
) -> io::Result<Vec<u8>> {
    tokio::time::timeout(read_timeout, async {
        let head = format!("POST {path} HTTP/1.1\r\nHost: {fqdn}\r\nConnection: close\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n\r\n", body.len());
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body).await?;
        let mut raw = Vec::new();
        const LIMIT: u64 = 17 * 1024 * 1024;
        if stream.take(LIMIT).read_to_end(&mut raw).await? as u64 == LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(raw)
    }).await.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

enum Target<'a> {
    Url(&'a str),
    Name(&'a str),
}

fn resolve(koi: &KoiBridge, target: Target<'_>) -> Result<(String, String), Failure> {
    let unavailable = || {
        (
            FleetFailureKind::TransportError,
            "Koi member route unavailable or ambiguous".to_owned(),
        )
    };
    if !koi.is_local() {
        return Err(unavailable());
    }
    if let Some(view) = koi.inventory().map_err(|_| unavailable())? {
        if view.roster_stale || view.coverage != Coverage::Available {
            return Err(unavailable());
        }
        let peer = view
            .peers
            .into_iter()
            .find(|p| match target {
                Target::Url(url) => p.https_url == url.trim_end_matches('/'),
                Target::Name(name) => p.machine_name == name,
            })
            .filter(|p| {
                !p.is_local
                    && p.member_callable
                    && p.endpoint_ready != Some(false)
                    && p.trust_state == TrustState::Verified
                    && member::valid_key_id(&p.machine_key_id)
            })
            .ok_or_else(unavailable)?;
        return Ok((peer.fqdn, peer.machine_key_id));
    }
    koi.legacy_target(|name, url| match target {
        Target::Name(expected) => name == expected,
        Target::Url(expected) => url == expected.trim_end_matches('/'),
    })
    .ok_or_else(unavailable)
}

pub(super) fn resolve_name(koi: &KoiBridge, name: &str) -> io::Result<(String, String)> {
    if name.is_empty() || name != sanitize_dns_label(name) {
        return Err(denied());
    }
    resolve(koi, Target::Name(name)).map_err(|_| denied())
}

/// Authenticated duplex connection for a local console stream. Only roster
/// machine labels are accepted. Never accept a URL or route from the browser.
pub async fn open_member(
    name: String,
) -> io::Result<(String, impl AsyncRead + AsyncWrite + Unpin + Send + 'static)> {
    open_pinned(name, None).await
}

pub async fn open_pinned(
    name: String,
    expected: Option<String>,
) -> io::Result<(String, impl AsyncRead + AsyncWrite + Unpin + Send + 'static)> {
    let (fqdn, pin) =
        tokio::task::spawn_blocking(move || resolve_name(&KoiBridge::from_env(), &name))
            .await
            .map_err(io::Error::other)??;
    if expected.is_some_and(|id| id != pin) {
        return Err(denied());
    }
    let stream = dial(&fqdn, &pin).await?;
    Ok((fqdn, stream))
}

pub(super) fn post(
    koi: &KoiBridge,
    url: &str,
    body: &[u8],
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<S2Response, Failure> {
    let (fqdn, pin) = resolve(koi, Target::Url(url))?;
    // The synchronous provider may already run inside a Tokio executor.
    let raw = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(exchange(&fqdn, &pin, body, connect_timeout, read_timeout))
            })?
            .join()
            .map_err(|_| io::Error::other("member worker failed"))?
    })
    .map_err(|err| {
        (
            http_client::classify_io_error(&err),
            format!("Koi member transport to {fqdn} failed: {err}"),
        )
    })?;
    let response = http_client::read_http_response_classified(&mut raw.as_slice(), &fqdn, 443)?;
    http_client::decode_json_response_classified(&fqdn, 443, response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_authority() {
        assert_eq!(
            authority(" My  PC! ", "LAB.internal").unwrap(),
            "s2.my-pc.lab.internal"
        );
        assert!(authority("???", "lab").is_none());
        assert!(authority("desk", "lab:443").is_none());
        assert!(authority("desk", "lab.\n").is_none());
    }
    #[tokio::test]
    async fn requires_exact_koi_ack_before_http() {
        for ok in [true, false] {
            let (mut client, mut server) = tokio::io::duplex(512);
            let pin = "a".repeat(64);
            let line = format!("KOI/2 connect s2.node.lab {pin}\n");
            let responder = async {
                let mut req = vec![0; line.len()];
                server.read_exact(&mut req).await.unwrap();
                assert_eq!(req, line.as_bytes());
                let ack = if ok {
                    line.clone()
                } else {
                    line.replace("node", "fake")
                };
                server
                    .write_all(format!("READY {ack}").as_bytes())
                    .await
                    .unwrap();
            };
            let (result, ()) = tokio::join!(
                member::connect_on(&mut client, "s2.node.lab", &pin),
                responder
            );
            assert_eq!(result.is_ok(), ok);
        }
    }
}
