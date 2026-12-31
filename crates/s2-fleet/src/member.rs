//! Koi owns the authenticated network connection. This client never dials
//! a peer address and waits for an exact, target-bound ACK before sending HTTP.
use super::{KoiBridge, http_client};
use koi_wire::{Coverage, TrustState, member, sanitize_dns_label};
use s2_engine::S2Response;
use s2_spec::FleetFailureKind;
use std::{io, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(test)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

// Independent broker opt-ins. A catalog addition must never grant relay access.
#[cfg(any(windows, test))]
const WORKLOAD_READ: &[&str] = &[
    "system.metric.inventory",
    "system.power.battery",
    "system.power.battery.inventory",
    "system.condition.inventory",
    "system.thermal.readings",
    "system.package.suggestion.inventory",
    "system.diagnostics",
    "system.power.readiness",
    "system.power.history",
    "system.power.inhibitors",
    "system.power.coverage",
];
#[cfg(any(windows, test))]
const SUGGESTION_READ: &[&str] = &[
    "system.power.battery",
    "system.condition.inventory",
    "system.package.suggestion.inventory",
    "system.power",
    "system.power.policy",
    "system.power.source",
    "system.thermal.readings",
    "system.power.coverage",
    "system.power.inhibitors",
    "system.power.history",
    "system.power.readiness",
    "system.diagnostics",
    "system.power.battery.inventory",
    "system.power.battery.supported",
    "system.power.battery.present",
    "system.power.battery.count",
    "system.power.battery.state",
    "system.power.battery.charge",
    "system.power.battery.capacity",
    "system.power.battery.design_capacity",
    "system.power.battery.energy",
    "system.power.battery.health",
    "system.power.battery.draw",
    "system.power.battery.voltage",
    "system.power.battery.temperature",
    "system.power.battery.cycles",
    "system.power.battery.runtime",
    "system.power.battery.time_to_full",
    "system.power.battery.critical",
];
#[test]
fn broker_paths_are_declared() {
    for path in WORKLOAD_READ.iter().chain(SUGGESTION_READ) {
        assert!(s2_spec::Catalog::lookup(path).is_some(), "{path}");
    }
}
/// The workload evaluator requests unmodified detail rows for exactly these domains.
#[cfg(any(windows, test))]
pub fn workload_read(query: &s2_spec::ResourceWireQuery) -> bool {
    use s2_spec::ResourcePath as R;
    if query.point_key.is_some() {
        return false;
    }
    match query.resource {
        R::COMPUTE_MEMORY_INVENTORY | R::STORAGE_VOLUME_INVENTORY => {
            query.details && query.wire_query == Default::default()
        }
        resource => WORKLOAD_READ.contains(&resource.name()),
    }
}

#[test]
fn broker_limits_workload_reads_to_evaluator_shapes() {
    for domain in [
        "system.compute.memory.inventory",
        "system.storage.volume.inventory",
        "system.package.inventory",
        "system.service.inventory",
    ] {
        let mut q = s2_spec::ResourceWireQuery::new(
            s2_spec::ResourcePath::resolve(domain).unwrap(),
            None,
            Default::default(),
            true,
        );
        assert_eq!(
            workload_read(&q),
            matches!(
                domain,
                "system.compute.memory.inventory" | "system.storage.volume.inventory"
            )
        );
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
    let command = s2_engine::parse_command_str(&request.cmd).ok()?;
    let plan = command.plan().ok()?;
    if plan.mutates() || plan.streams() {
        return None;
    }
    let resource = match command {
        s2_engine::S2Command::NamespaceGet {
            path,
            output_format: None,
            mime_hint: None,
            capture_opts: None,
            ..
        } => s2_spec::Catalog::resolve(&path)?.path,
        s2_engine::S2Command::ActionInvoke {
            subject,
            mode: s2_engine::ActionMode::Plan,
            steps,
            output_format: None,
        } if subject.canonical == "system.power.policy"
            && steps.len() == 1
            && matches!(steps[0].verb.as_str(), "awake" | "restore") =>
        {
            "system.power.policy"
        }
        s2_engine::S2Command::Query(q) if q.having.is_none() && q.output_format.is_none() => {
            q.domain.name()
        }
        _ => return None,
    };
    if SUGGESTION_READ.contains(&resource) {
        serde_json::to_vec(&request).ok()
    } else {
        None
    }
}

#[test]
fn broker_admits_only_supported_read_collections() {
    for (cmd, allowed) in [
        (
            "system.condition.inventory where severity=warning select id,state",
            true,
        ),
        ("condition[thermal.pressure] details", true),
        ("conditions; power do suspend", false),
        ("run conditions", false),
        ("power.policy plan awake", true),
        ("power.policy plan restore", true),
        ("power.policy do awake", false),
        ("power.policy plan restore and awake", false),
        (
            "power.policy plan awake then power.policy do restore",
            false,
        ),
        ("service/Spooler do restart", false),
        ("power select source", true),
        ("power.coverage select capability,state", true),
        ("thermal.readings select temperature_c", true),
        ("power.battery.inventory select health", true),
        ("power do battery.inventory", false),
        ("battery.inventory select charge", true),
        ("battery.present", true),
        ("recording.inventory", false),
        ("battery.missing", false),
        ("battery/pack-0.charge", true),
        ("power.inhibitors where effect=delay", true),
        ("power.history take 5", true),
        ("power.readiness select sleep,wake,workload", true),
        ("power.readiness; power do suspend", false),
        ("power do readiness", false),
        ("power.history; power do reboot", false),
        ("diagnostics where category=storage", true),
        ("power do suspend", false),
        ("diagnostics; power do shutdown", false),
        (
            "package.suggestion.inventory where category=media select id",
            true,
        ),
        (
            "package.suggestion.inventory; package do install foo",
            false,
        ),
        ("package.suggestion plan install", false),
        ("package.suggestion do install", false),
        ("fleet/all package.suggestion.inventory", false),
        ("packages", false),
    ] {
        let body = serde_json::to_vec(&serde_json::json!({"cmd": cmd})).unwrap();
        assert_eq!(suggestion_read(&body).is_some(), allowed, "{cmd}");
    }
    assert!(suggestion_read(br#"{"cmd":"package.suggestion.inventory","other":1}"#).is_none());
}

/// Koi's root-owned IPC directory. Linux does not require /var/run to
/// alias /run. Both sides must use the same directory as the daemon.
#[cfg(unix)]
pub fn member_runtime_dir() -> io::Result<&'static std::path::Path> {
    use std::os::unix::fs::MetadataExt;
    let dir = std::path::Path::new(if cfg!(target_os = "linux") {
        "/run"
    } else {
        "/var/run"
    });
    for parent in dir.ancestors() {
        let meta = parent.symlink_metadata()?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(denied());
        }
    }
    Ok(dir)
}

#[cfg(unix)]
async fn dial(
    fqdn: &str,
    pin: &str,
) -> io::Result<impl AsyncRead + AsyncWrite + Unpin + Send + use<>> {
    member::dial_with(fqdn, pin, || async {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let path = member_runtime_dir()?.join("koi-mesh.sock");
        let meta = path.symlink_metadata()?;
        if !meta.file_type().is_socket() || meta.uid() != 0 {
            return Err(denied());
        }
        let stream = tokio::net::UnixStream::connect(path).await?;
        if stream.peer_cred()?.uid() != 0 {
            return Err(denied());
        }
        Ok(stream)
    })
    .await
}

#[cfg(windows)]
async fn dial(
    fqdn: &str,
    pin: &str,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    member::dial_with(fqdn, pin, s2_adapter_windows::koi_pipe::open).await
}

fn deadline_error(stage: &str, limit: Duration) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("Koi {stage} timed out after {} ms", limit.as_millis()),
    )
}

fn before_request(error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("KOI/2 connection failed before S² request dispatch ({error})"),
    )
}

async fn exchange(
    #[cfg(windows)] koi: &KoiBridge,
    fqdn: &str,
    pin: &str,
    body: &[u8],
    connect_timeout: Duration,
    read_timeout: Duration,
) -> io::Result<http_client::HttpResponse> {
    #[cfg(unix)]
    let stream = tokio::time::timeout(connect_timeout, dial(fqdn, pin))
        .await
        .map_err(|_| deadline_error("member connection", connect_timeout))?
        .map_err(before_request)?;
    #[cfg(windows)]
    let stream = {
        let opened = tokio::time::timeout(connect_timeout, s2_adapter_windows::koi_pipe::open())
            .await
            .map_err(|_| deadline_error("pipe open", connect_timeout))?;
        // Only a denied open (before a Koi request exists) can use the broker.
        // Never retry a failed handshake, failed proof or transmitted query.
        if opened.as_ref().is_err_and(|e| e.raw_os_error() == Some(5))
            && (body == br#"{"cmd":"card"}"#
                || suggestion_read(body).is_some()
                || serde_json::from_slice::<s2_spec::ResourceWireQuery>(body)
                    .is_ok_and(|q| workload_read(&q)))
        {
            let name = fqdn.split('.').nth(1).ok_or_else(denied)?;
            let port = koi.broker_port().ok_or_else(denied)?;
            let host = format!("127.0.0.1:{port}");
            let local =
                tokio::time::timeout(connect_timeout, tokio::net::TcpStream::connect(&host))
                    .await
                    .map_err(|_| deadline_error("broker connection", connect_timeout))??;
            if !s2_adapter_windows::local_relay::verified(local.local_addr()?, port) {
                return Err(denied());
            }
            let path = format!("/api/v1/member/{name}/metrics/{pin}");
            return request(local, &host, &path, body, read_timeout).await;
        }
        let mut stream = opened.map_err(before_request)?;
        tokio::time::timeout(connect_timeout, member::connect_on(&mut stream, fqdn, pin))
            .await
            .map_err(|_| deadline_error("member handshake", connect_timeout))?
            .map_err(before_request)?;
        stream
    };
    request(stream, fqdn, "/api/v1/s2", body, read_timeout).await
}

async fn request(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    fqdn: &str,
    path: &str,
    body: &[u8],
    read_timeout: Duration,
) -> io::Result<http_client::HttpResponse> {
    let request = http_client::make_request("POST", fqdn, path, Some(body), "application/json")?;
    http_client::exchange(stream, request, read_timeout).await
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

/// Use only the locally validated invocation view. KOI/2 still authenticates
/// this exact key and route on each new connection, including after rotation.
pub(super) async fn post_pinned(
    #[cfg_attr(not(windows), allow(unused_variables))] koi: &KoiBridge,
    fqdn: &str,
    pin: &str,
    body: &[u8],
    limits: http_client::RequestTimeouts,
) -> Result<S2Response, Failure> {
    let response = exchange(
        #[cfg(windows)]
        koi,
        fqdn,
        pin,
        body,
        limits.connect_timeout,
        limits.read_timeout,
    )
    .await
    .map_err(|err| {
        (
            http_client::classify_io_error(&err),
            format!("Koi member transport to {fqdn} failed: {err}"),
        )
    })?;
    http_client::decode_body_classified(fqdn, 443, response, S2Response::from_json)
}

pub(super) fn post(
    koi: &KoiBridge,
    url: &str,
    body: &[u8],
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<S2Response, Failure> {
    let (fqdn, pin) = resolve(koi, Target::Url(url))?;
    s2_engine::schedule::wait(post_pinned(
        koi,
        &fqdn,
        &pin,
        body,
        http_client::RequestTimeouts {
            connect_timeout,
            read_timeout,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn early_close_reports_the_stage_without_changing_classification() {
        let error = before_request(io::ErrorKind::UnexpectedEof.into());
        assert!(error.to_string().contains("before S² request dispatch"));
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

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

#[test]
fn broker_refuses_every_live_catalog_binding() {
    use s2_spec::catalog::TargetCardinality::*;
    for b in s2_spec::Catalog::bindings() {
        let suffix = match b.cardinality {
            KeyedItem => "/Spooler",
            Selection if b.subject == "system.service.inventory" => " where id=Spooler",
            Selection if b.subject == "system.package.suggestion.inventory" => {
                " where installable=true"
            }
            _ => "",
        };
        let args = match (b.action, b.cardinality) {
            ("system.power.wake", _) => " sample",
            ("system.package.suggestion.install", Singleton) => " preview-jpeg",
            ("system.package.install" | "system.package.remove", _) => " example",
            _ => "",
        };
        let cmd = format!("{}{suffix} do {}{args}", b.subject, b.verb);
        assert!(
            s2_engine::parse_command_str(&cmd)
                .unwrap()
                .plan()
                .unwrap()
                .mutates(),
            "{cmd}"
        );
        let body = serde_json::to_vec(&serde_json::json!({"cmd": cmd})).unwrap();
        assert!(suggestion_read(&body).is_none(), "{cmd}");
    }
}
