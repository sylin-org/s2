use crate::{ApiError, ErrorBody};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use s2_engine::{
    PipelineSource, PipelineSpec, S2Command, S2Engine, S2Error, WatchSpec, parse_command_str,
    parse_fleet_scope_prefix,
};
use s2_spec::{CanonicalDomain, KoiSpaceSummary, PolicyDenial, PolicyVerb, TrustRing};
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

pub(super) fn command_contains_mutation(cmd: &S2Command) -> bool {
    match cmd {
        S2Command::ServiceAction { dry_run: false, .. }
        | S2Command::NamespaceSet { dry_run: false, .. }
        | S2Command::NamespaceRun { dry_run: false, .. } => true,
        S2Command::Batch { clauses, .. } => clauses.iter().any(command_contains_mutation),
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            parse_command_str(stripped).is_ok_and(|inner| command_contains_mutation(&inner))
        }
        _ => false,
    }
}

pub(super) fn force_dry_run(cmd: &mut S2Command) {
    match cmd {
        S2Command::ServiceAction { dry_run, .. }
        | S2Command::NamespaceSet { dry_run, .. }
        | S2Command::NamespaceRun { dry_run, .. } => {
            *dry_run = true;
        }
        S2Command::Batch { clauses, .. } => {
            for clause in clauses {
                force_dry_run(clause);
            }
        }
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            if parse_command_str(stripped).is_ok_and(|inner| command_contains_mutation(&inner)) {
                inner_cmd.push_str(" --dry-run");
            }
        }
        _ => {}
    }
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

pub(super) fn has_forwarding_headers(headers: &HeaderMap) -> bool {
    ["x-forwarded-for", "x-real-ip", "forwarded", "x-forwarded-proto",
     "x-forwarded-host", "x-koi-caller"].iter().any(|key| headers.contains_key(*key))
}

fn extract_host_without_port(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::HOST)?.to_str().ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let host = if let Some(after_open) = lower.strip_prefix('[') {
        after_open.split(']').next().unwrap_or("")
    } else {
        lower.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}

fn extract_origin_host_without_port(headers: &HeaderMap) -> Option<Option<String>> {
    let raw = headers.get(header::ORIGIN)?.to_str().ok()?.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
        return Some(None);
    }
    let rest = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("https://"))?;
    let authority = rest.split('/').next().unwrap_or("").trim().to_ascii_lowercase();
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        after_open.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        Some(None)
    } else {
        Some(Some(host.to_owned()))
    }
}

fn is_loopback_host_name(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn is_allowed_koi_host(host: &str, koi: &KoiSpaceSummary) -> bool {
    if !koi.connected {
        return false;
    }
    let suffix = koi.suffix.trim().trim_start_matches('.').to_ascii_lowercase();
    let matches_suffix =
        !suffix.is_empty() && (host == suffix || host.ends_with(&format!(".{suffix}")));
    let matches_route = koi
        .local_routes
        .iter()
        .any(|r| !r.fqdn.is_empty() && r.fqdn.eq_ignore_ascii_case(host));
    matches_suffix || matches_route
}

/// Validates `Host` (DNS-rebinding defense) and, on state-changing/POST/PUT routes, `Origin`
/// (cross-origin browser CSRF defense).
fn validate_request_host_and_origin(
    headers: &HeaderMap,
    check_origin: bool,
    koi: &KoiSpaceSummary,
) -> Result<(), ApiError> {
    let mut primary_host: Option<String> = None;
    for raw_val in headers.get_all(header::HOST) {
        let raw = raw_val.to_str().unwrap_or("").trim();
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        let host = if let Some(after_open) = lower.strip_prefix('[') {
            after_open.split(']').next().unwrap_or("")
        } else {
            lower.split(':').next().unwrap_or("")
        };
        let allowed = !host.is_empty()
            && (is_loopback_host_name(host)
                || host.parse::<IpAddr>().is_ok()
                || host.ends_with(".local")
                || is_allowed_koi_host(host, koi));
        if !allowed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorBody::simple(
                    "host_rejected",
                    format!("untrusted Host header `{host}` rejected (DNS rebinding protection)"),
                    "Connect via localhost, an IP literal, a `.local` mDNS hostname, or a configured Koi mesh FQDN.",
                ),
            ));
        }
        if primary_host.is_none() {
            primary_host = Some(host.to_owned());
        }
    }

    if check_origin && let Some(origin_opt) = extract_origin_host_without_port(headers) {
        let Some(origin_host) = origin_opt else {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorBody::simple(
                    "origin_rejected",
                    "null or malformed Origin header rejected (CSRF protection)",
                    "Send requests from the same origin as the S² console or from a non-browser client without an Origin header.",
                ),
            ));
        };
        let allowed = match primary_host.as_deref() {
            Some(host) if origin_host == host => true,
            Some(host) if is_loopback_host_name(host) && is_loopback_host_name(&origin_host) => true,
            None if is_loopback_host_name(&origin_host) => true,
            _ => is_allowed_koi_host(&origin_host, koi),
        };
        if !allowed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorBody::simple(
                    "origin_rejected",
                    format!("cross-origin request from `{origin_host}` rejected (CSRF protection)"),
                    "Send state-changing requests from the same origin as the S² console or omit the browser Origin header in CLI/automation clients.",
                ),
            ));
        }
    }

    Ok(())
}

/// Only the transport can install this extension. No HTTP field grants membership.
#[derive(Clone, Copy)]
pub(super) struct Ingress(pub(super) TrustRing);

pub(super) struct MaybeConnectInfo {
    addr: Option<SocketAddr>,
    ingress: Option<Ingress>,
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for MaybeConnectInfo {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self {
            addr: parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0),
            ingress: parts.extensions.get::<Ingress>().copied(),
        })
    }
}

/// A public or unclassified socket never becomes Mesh. Only a direct loopback
/// client using a loopback authority can exercise local TCP privileges.
pub(super) fn classify_caller_ring(peer_ip: Option<IpAddr>, headers: &HeaderMap) -> TrustRing {
    if peer_ip.map(normalize_ip).is_some_and(|ip| ip.is_loopback())
        && !has_forwarding_headers(headers)
        && extract_host_without_port(headers).is_some_and(|host| is_loopback_host_name(&host))
    {
        TrustRing::Local
    } else {
        TrustRing::Lan
    }
}

pub(super) async fn resolve_caller_ring_and_validate(
    engine: &Arc<S2Engine>,
    connect_info: MaybeConnectInfo,
    headers: &HeaderMap,
    check_origin: bool,
) -> Result<TrustRing, ApiError> {
    // The private listener validates the exact authority and origin before
    // dispatch. It has no dependency on a discoverable, ordinary Koi route.
    if let Some(Ingress(ring)) = connect_info.ingress
        && ring != TrustRing::Lan
    {
        return Ok(ring);
    }
    let needs_koi = extract_host_without_port(headers).is_some_and(|h| {
        !is_loopback_host_name(&h) && h.parse::<IpAddr>().is_err() && !h.ends_with(".local")
    }) || (check_origin && headers.contains_key(header::ORIGIN));
    let koi = if needs_koi {
        let eng = Arc::clone(engine);
        tokio::task::spawn_blocking(move || eng.koi_space_summary()).await.unwrap_or_default()
    } else {
        KoiSpaceSummary::default()
    };
    validate_request_host_and_origin(headers, check_origin, &koi)?;
    Ok(connect_info.ingress.map_or_else(
        || classify_caller_ring(connect_info.addr.map(|a| a.ip()), headers),
        |ingress| ingress.0,
    ))
}

pub(super) fn watch_policy_target(spec: &WatchSpec) -> String {
    if let Some(ref sp) = spec.spectrum {
        sp.policy_namespace()
    } else if let Some(ref disp) = spec.display {
        disp.policy_namespace()
    } else if let Some(ref con) = spec.console {
        con.policy_namespace()
    } else if let Some(ref ns) = spec.namespace {
        ns.policy_namespace().to_owned()
    } else {
        format!("system.telemetry.{}", spec.domain.name())
    }
}

pub(super) fn check_pipeline_policy(
    engine: &S2Engine,
    pipeline: &PipelineSpec,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<(), S2Error> {
    for target in pipeline.policy_targets() {
        engine.check_policy(&target, PolicyVerb::Stream, caller_ring, read_only)?;
    }
    for source in &pipeline.sources {
        if let PipelineSource::Audio { direction, device_key, .. } = source {
            let role = direction.as_str();
            let key = device_key.as_ref().map_or(String::new(), |id| format!("/{id}"));
            engine.check_policy(&format!("system.audio.{role}{key}.samples"), PolicyVerb::Stream, caller_ring, read_only)?;
        }
    }
    Ok(())
}

fn check_mutation_policy(
    engine: &S2Engine,
    namespace: &str,
    verb: PolicyVerb,
    caller_ring: TrustRing,
) -> Result<(), S2Error> {
    if caller_ring == TrustRing::Lan {
        return Err(S2Error::PolicyDenied(Box::new(PolicyDenial {
            namespace: namespace.to_owned(),
            verb: verb.as_str().to_owned(),
            required_ring: TrustRing::Mesh.as_str().to_owned(),
            caller_ring: caller_ring.as_str().to_owned(),
            message: format!(
                "remote mutation `{verb}` on `{namespace}` requires verified Koi mesh identity and explicit authorization (unverified `lan` callers are rejected)"
            ),
            hint: "Authenticate through a verified Koi mesh HTTPS route and explicitly grant policy authorization for this namespace, or append `--dry-run` to preview."
                .to_owned(),
        })));
    }
    engine.check_policy(namespace, verb, caller_ring, false)
}

pub(super) fn check_command_policy(
    engine: &S2Engine,
    cmd: &S2Command,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<(), S2Error> {
    match cmd {
        S2Command::NamespaceGet { path, .. } => {
            engine.check_policy(&path.canonical, PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::NamespaceSet { path, dry_run, .. } => {
            if *dry_run {
                engine.check_policy(&path.canonical, PolicyVerb::Read, caller_ring, read_only)
            } else {
                check_mutation_policy(engine, &path.canonical, PolicyVerb::Write, caller_ring)
            }
        }
        S2Command::NamespaceRun { path, dry_run, .. } => {
            if *dry_run {
                engine.check_policy(&path.canonical, PolicyVerb::Read, caller_ring, read_only)
            } else {
                check_mutation_policy(engine, &path.canonical, PolicyVerb::Run, caller_ring)
            }
        }
        S2Command::ServiceAction { dry_run, .. } => {
            if *dry_run {
                Ok(())
            } else {
                check_mutation_policy(engine, "system.services", PolicyVerb::Write, caller_ring)
            }
        }
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            if let Ok(inner) = parse_command_str(stripped) {
                check_command_policy(engine, &inner, caller_ring, read_only)
            } else {
                Ok(())
            }
        }
        S2Command::Watch(spec) => {
            if let Some(ref pipeline) = spec.pipeline {
                check_pipeline_policy(engine, pipeline, caller_ring, read_only)
            } else {
                let target = watch_policy_target(spec);
                engine.check_policy(&target, PolicyVerb::Stream, caller_ring, read_only)
            }
        }
        S2Command::Batch { clauses, .. } => {
            for clause in clauses {
                check_command_policy(engine, clause, caller_ring, read_only)?;
            }
            Ok(())
        }
        S2Command::Help
        | S2Command::DescribeOverview
        | S2Command::DescribeDomain(_)
        | S2Command::DescribeNamespace(_)
        | S2Command::Ask(_) => Ok(()),
        S2Command::HostRollup => {
            engine.check_policy("system.telemetry.this", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::Card => {
            engine.check_policy("system.telemetry.card", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::Doctor => {
            engine.check_policy("system.telemetry.doctor", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::Setup { .. } => {
            engine.check_policy("system.telemetry.setup", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::Explain(_) => {
            engine.check_policy("system.telemetry.explain", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::Snapshot { .. } => {
            engine.check_policy("system.telemetry.snapshot", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::Diff { .. } => {
            engine.check_policy("system.telemetry.diff", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::WorkloadRecommend { .. } => {
            engine.check_policy("system.telemetry.suitable", PolicyVerb::Read, caller_ring, read_only)
        }
        S2Command::Query(q) => {
            if q.domain == CanonicalDomain::Capabilities {
                Ok(())
            } else {
                let target = format!("system.telemetry.{}", q.domain.name());
                engine.check_policy(&target, PolicyVerb::Read, caller_ring, read_only)
            }
        }
    }
}

// Only the server opts in. The server future owns the subscription so dropping
// the listener also drops the OS watcher, with no detached worker to stop.
struct PolicyWatch {
    path: std::path::PathBuf,
    signals: linqr_fs::FsSignals,
    previous: Option<String>,
}

impl PolicyWatch {
    fn open(path: std::path::PathBuf) -> Option<Self> {
        let parent = path.parent()?;
        std::fs::create_dir_all(parent).ok()?;
        let signals = linqr_fs::fs.files(parent).signals().ok()?;
        Some(Self {
            path,
            signals,
            previous: None,
        })
    }

    async fn refresh(&mut self, engine: &S2Engine) -> bool {
        let path = self.path.clone();
        let read = tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut raw = String::new();
            let mut file = std::fs::File::open(path)?.take(1024 * 1024 + 1);
            file.read_to_string(&mut raw)?;
            if raw.len() > 1024 * 1024 {
                return Err(std::io::Error::other("Policy exceeds size limit"));
            }
            Ok(raw)
        })
        .await;
        let raw = match read {
            Ok(Ok(raw)) => raw,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                self.previous = None;
                return false;
            }
            _ => {
                eprintln!("Warning: policy file unreadable. Keeping the active policy.");
                return false;
            }
        };
        // Directory invalidations can also describe unrelated files or several
        // notifications for the same atomic rename. Never reapply a stale edit.
        if self.previous.as_ref() == Some(&raw) {
            return false;
        }
        let parsed = s2_spec::CapabilityPolicy::parse_json_strict(&raw);
        self.previous = Some(raw);
        let Ok(policy) = parsed else {
            eprintln!("Warning: invalid policy JSON. Keeping the last valid policy.");
            return false;
        };
        if engine.policy() == policy {
            return false;
        }
        engine.set_policy(policy);
        true
    }

    async fn next(&mut self, engine: &S2Engine) -> Option<bool> {
        use futures_util::StreamExt;
        self.signals.next().await?;
        // Coalesce the truncate/write pair before reading the replacement.
        tokio::time::sleep(std::time::Duration::from_millis(35)).await;
        Some(self.refresh(engine).await)
    }
}

pub(super) async fn follow_policy(engine: Arc<S2Engine>) {
    if std::env::var("S2_POLICY_HOT_RELOAD").as_deref() == Ok("1") {
        if let Some(mut watch) =
            s2_spec::CapabilityPolicy::default_policy_path().and_then(PolicyWatch::open)
        {
            watch.refresh(&engine).await;
            while watch.next(&engine).await.is_some() {}
        }
        eprintln!("Warning: policy notifications unavailable. Keeping the active policy.");
    }
    std::future::pending::<()>().await;
}

#[cfg(test)]
mod policy_watch_tests {
    use super::*;
    use s2_engine::{FixtureAdapter, codec::current_policy_epoch};
    use s2_spec::{CapabilityPolicy, PolicyPosture};
    use std::{fs, time::Duration};

    async fn edit_policy(valid: bool) {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        let original = CapabilityPolicy::for_posture(PolicyPosture::TrustedMesh);
        let replacement = CapabilityPolicy::for_posture(PolicyPosture::OpenLanRead);
        engine.set_policy(original.clone());
        let dir = std::env::temp_dir().join(format!(
            "s2-policy-{}-{}-{}",
            std::process::id(),
            valid,
            current_policy_epoch()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("policy.json");
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut watcher = PolicyWatch::open(path.clone()).unwrap();
        watcher.refresh(&engine).await;
        let epoch = current_policy_epoch();
        let raw = if valid {
            serde_json::to_string(&replacement).unwrap()
        } else {
            "{broken".to_string()
        };
        fs::write(&path, &raw).unwrap();
        let applied = tokio::time::timeout(Duration::from_secs(4), watcher.next(&engine))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(watcher.previous.as_ref(), Some(&raw));
        assert_eq!(applied, valid);
        assert_eq!(current_policy_epoch(), epoch + u64::from(valid));
        assert_eq!(engine.policy(), if valid { replacement } else { original });
        drop(watcher);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[tokio::test]
    async fn policy_file_edit_hot_reloads_and_bumps_policy_epoch() {
        edit_policy(true).await
    }

    #[tokio::test]
    async fn malformed_policy_file_edit_preserves_last_good_policy() {
        edit_policy(false).await
    }
}
