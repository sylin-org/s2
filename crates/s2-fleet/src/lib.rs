#![forbid(unsafe_code)]

pub mod advertise;
pub mod http_client;
pub mod koi;
mod member;
pub use member::open_member;
#[cfg(windows)]
pub use member::open_pinned;
#[cfg(windows)]
pub use member::{suggestion_read, workload_read};
mod viewer;

pub use advertise::MdnsAdvertiser;
pub use koi::{KoiBridge, KoiRegistrar, KoiSpaceContext, PeerSignals, TransportAssurance};

use mdns_sd::{ServiceEvent, ServiceInfo};
use s2_engine::{
    FleetProvider, S2Command, S2Error, S2Response, parse_command_str, parse_fleet_scope_prefix,
    tokenize_command_str,
};
use s2_spec::{CardTrust, FleetFailureKind, KoiSpaceSummary, MachineCard, VersionedWireQuery};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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
const KOI_CA_CACHE_TTL: Duration = Duration::from_secs(300);

static CA_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns `true` when `cmd` performs a live remote state mutation (not `--dry-run`).
///
/// Mutating commands include:
/// - `service <id> start|stop|restart|enable|disable` (without `--dry-run`)
/// - `set ...` (without `--dry-run`)
/// - `run ...` (without `--dry-run`)
/// - `snapshot <path>` (writes a file on the remote host)
/// - Any `then` / `also` batch or nested `lan/...` command containing a live mutating clause.
///
/// Read-only queries (`this`, `doctor`, `card`, `memory`, `storage`, `devices`, `services`,
/// `processes`, `sockets`, `metrics`, `setup`, `get ...`, `describe`, `help`, `ask`, and any
/// command with `--dry-run`) return `false`.
pub fn is_mutating_remote_cmd(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }

    if let Ok(parsed) = parse_command_str(trimmed) {
        return command_is_mutating(&parsed);
    }

    // Fallback token scan for commands that do not parse locally (e.g., remote-only namespaces).
    let tokens = tokenize_command_str(trimmed).unwrap_or_else(|_| {
        trimmed
            .split_ascii_whitespace()
            .map(ToOwned::to_owned)
            .collect()
    });
    clauses_contain_live_mutation(&tokens)
}

fn command_is_mutating(cmd: &S2Command) -> bool {
    match cmd {
        S2Command::ServiceAction { dry_run, .. }
        | S2Command::NamespaceSet { dry_run, .. }
        | S2Command::NamespaceRun { dry_run, .. } => !dry_run,
        S2Command::Snapshot { path } => path.is_some(),
        S2Command::Batch { clauses, .. } => clauses.iter().any(command_is_mutating),
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            is_mutating_remote_cmd(stripped)
        }
        S2Command::Help
        | S2Command::DescribeOverview
        | S2Command::DescribeDomain(_)
        | S2Command::DescribeNamespace(_)
        | S2Command::Ask(_)
        | S2Command::HostRollup
        | S2Command::Card
        | S2Command::Doctor
        | S2Command::Setup { .. }
        | S2Command::Explain(_)
        | S2Command::Diff { .. }
        | S2Command::NamespaceGet { .. }
        | S2Command::Watch(_)
        | S2Command::WorkloadRecommend { .. }
        | S2Command::Query(_) => false,
    }
}

fn clauses_contain_live_mutation(tokens: &[String]) -> bool {
    let mut start = 0_usize;
    for (idx, tok) in tokens.iter().enumerate() {
        if tok.eq_ignore_ascii_case("then") || tok.eq_ignore_ascii_case("also") {
            if single_clause_is_mutating(&tokens[start..idx]) {
                return true;
            }
            start = idx + 1;
        }
    }
    single_clause_is_mutating(&tokens[start..])
}

fn single_clause_is_mutating(clause: &[String]) -> bool {
    if clause.is_empty() {
        return false;
    }

    let mut slice = clause;
    if slice[0].eq_ignore_ascii_case("this") {
        slice = &slice[1..];
        if slice.is_empty() {
            return false;
        }
    }
    if slice[0].to_ascii_lowercase().starts_with("lan/") {
        slice = &slice[1..];
        if slice.is_empty() {
            return false;
        }
        if matches!(
            slice[0].to_ascii_lowercase().as_str(),
            "global" | "scope=global" | "per_host" | "scope=per_host"
        ) {
            slice = &slice[1..];
            if slice.is_empty() {
                return false;
            }
        }
    }

    if slice
        .iter()
        .any(|t| t.eq_ignore_ascii_case("--dry-run") || t.eq_ignore_ascii_case("--dryrun"))
    {
        return false;
    }

    let head = slice[0].to_ascii_lowercase();
    match head.as_str() {
        "set" | "run" => true,
        "service" => slice.iter().skip(1).any(|tok| {
            matches!(
                tok.to_ascii_lowercase().as_str(),
                "start" | "stop" | "restart" | "enable" | "disable"
            )
        }),
        "snapshot" => slice.len() > 1,
        _ => false,
    }
}

/// Injectable verified HTTPS transport for executing S² remote commands and structured queries
/// over Koi's authenticated MeshHttps routes.
pub trait VerifiedHttpsTransport: Send + Sync + 'static {
    fn post_exec_verified(
        &self,
        https_url: &str,
        cmd: &str,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<S2Response, S2Error>;

    /// Executes a versioned structured [`VersionedWireQuery`] over verified HTTPS (`POST /api/v1/s2`),
    /// returning explicit [`FleetFailureKind`] classifications on error.
    fn post_wire_query_verified(
        &self,
        https_url: &str,
        _req: &VersionedWireQuery,
        _connect_timeout: Duration,
        _read_timeout: Duration,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        Err((
            FleetFailureKind::TransportError,
            format!(
                "verified HTTPS transport for `{https_url}` does not support structured wire_query execution"
            ),
        ))
    }
}

struct CachedWebRoot {
    pem_path: PathBuf,
    fetched_at: Instant,
}

impl Drop for CachedWebRoot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.pem_path);
    }
}

/// Joined peers use Koi's authenticated member transport. Explicit pinned
/// viewer configurations use the separate HTTPS viewer contract.
pub struct KoiVerifiedTransport {
    koi: KoiBridge,
    cached_ca: Mutex<Option<CachedWebRoot>>,
}

impl fmt::Debug for KoiVerifiedTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KoiVerifiedTransport")
            .field("koi", &self.koi)
            .finish_non_exhaustive()
    }
}

impl KoiVerifiedTransport {
    /// Creates a verified HTTPS transport sourcing its Certmesh Web Root CA from `koi`.
    pub fn new(koi: KoiBridge) -> Self {
        Self {
            koi,
            cached_ca: Mutex::new(None),
        }
    }

    fn ensure_ca_pem_path(&self) -> Result<PathBuf, S2Error> {
        let mut guard = self
            .cached_ca
            .lock()
            .map_err(|_| S2Error::Adapter("Koi CA cache mutex poisoned".to_owned()))?;

        if let Some(ref cached) = *guard
            && cached.fetched_at.elapsed() < KOI_CA_CACHE_TTL
            && cached.pem_path.is_file()
        {
            return Ok(cached.pem_path.clone());
        }

        let pem = self.koi.fetch_web_root_pem().map_err(|e| {
            S2Error::Adapter(format!(
                "failed to fetch Koi certmesh web-root CA: {e}"
            ))
        })?;

        let path = write_private_temp_pem(&pem)?;
        *guard = Some(CachedWebRoot {
            pem_path: path.clone(),
            fetched_at: Instant::now(),
        });
        Ok(path)
    }
    fn post_json_verified_classified(
        &self,
        https_url: &str,
        payload: &[u8],
        connect_timeout: Duration,
        read_timeout: Duration,
        viewer: Option<(&viewer::Origin, &str)>,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        if viewer.is_none() {
            return member::post(&self.koi, https_url, payload, connect_timeout, read_timeout);
        }
        if let Some((origin, _)) = viewer
            && origin.url != https_url
        {
            return Err((
                FleetFailureKind::TransportError,
                "protected viewer origin mismatch".into(),
            ));
        }
        let normalized_base = normalize_https_base_url(https_url)
            .map_err(|e| (FleetFailureKind::TransportError, e.to_string()))?;
        let pem_path = self
            .ensure_ca_pem_path()
            .map_err(|e| (FleetFailureKind::TransportError, e.to_string()))?;

        let exec_url = format!("{normalized_base}/api/v1/s2");
        let connect_secs = format!("{:.3}", connect_timeout.as_secs_f64().max(0.1));
        let max_secs = format!(
            "{:.3}",
            (connect_timeout + read_timeout).as_secs_f64().max(0.5)
        );
        let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };

        let mut cmd = Command::new(curl_bin);
        // Disable user curlrc files before any other argument.
        cmd.arg("--disable")
            .arg("--cacert")
            .arg(&pem_path)
            .arg("--silent")
            .arg("--show-error")
            .arg("--proto")
            .arg("=https")
            .arg("--proto-redir")
            .arg("=https");
        // Windows `curl.exe` uses Schannel, which fails with error 60 ("revocation status is
        // unknown") against private mesh CAs that do not publish public OCSP/CRL endpoints.
        // `--ssl-no-revoke` skips only external revocation lookups while preserving strict
        // CA chain, hostname, and certificate expiry validation against `--cacert`.
        #[cfg(windows)]
        cmd.arg("--ssl-no-revoke");

        let private_input;
        let input = if let Some((origin, token)) = viewer {
            private_input = viewer::curl_input(token, payload)?;
            cmd.args([
                "--http1.1",
                "--noproxy",
                "*",
                "--resolve",
                &origin.resolve,
                "--basic",
                "--config",
                "-",
            ]);
            private_input.as_slice()
        } else {
            cmd.args(["--data-binary", "@-"]);
            payload
        };

        let mut child = cmd
            .arg("--connect-timeout")
            .arg(&connect_secs)
            .arg("--max-time")
            .arg(&max_secs)
            .arg("-H")
            .arg("Content-Type: application/json")
            .arg("-H")
            .arg("Accept: application/json")
            .arg("-X")
            .arg("POST")
            .arg("-w")
            .arg("\n%{http_code}")
            .arg(&exec_url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    return (FleetFailureKind::CapabilityUnavailable,
                        format!("capability_unavailable: verified Koi HTTPS requires local `{curl_bin}`. Install curl on the calling machine and check PATH."));
                }
                (
                    FleetFailureKind::TransportError,
                    format!(
                        "failed to invoke `{curl_bin}` for verified Koi HTTPS transport to `{normalized_base}`: {e}"
                    ),
                )
            })?;

        if let Some(mut stdin) = child.stdin.take()
            && let Err(err) = stdin.write_all(input)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err((
                http_client::classify_io_error(&err),
                format!("failed to write verified request to {curl_bin}"),
            ));
        }

        let output = child.wait_with_output().map_err(|e| {
            (
                http_client::classify_io_error(&e),
                format!(
                    "failed awaiting `{curl_bin}` verified HTTPS response from `{normalized_base}`: {e}"
                ),
            )
        })?;

        if !output.status.success() {
            let stderr_text = String::from_utf8_lossy(&output.stderr);
            let detail = stderr_text.trim();
            let reason = if viewer.is_some() || detail.is_empty() {
                output.status.to_string()
            } else {
                detail.to_owned()
            };
            let kind = match output.status.code() {
                Some(28) => FleetFailureKind::Timeout,
                Some(6 | 7) => FleetFailureKind::Unreachable,
                _ => FleetFailureKind::TransportError,
            };
            return Err((
                kind,
                format!("verified Koi HTTPS request to `{normalized_base}` failed: {reason}"),
            ));
        }

        let (body_bytes, status) = split_curl_status_trailer(&output.stdout).ok_or_else(|| {
            (
                FleetFailureKind::InvalidResponse,
                format!(
                    "verified Koi HTTPS endpoint `{normalized_base}` returned no HTTP status code"
                ),
            )
        })?;

        if !(200..300).contains(&status) {
            let (kind, detail) = http_client::classify_http_error(status, body_bytes);
            if viewer.is_some() {
                let reason = match status {
                    401 => "local viewer credential rejected",
                    403 => "request denied by viewer or target policy",
                    502 | 503 => "protected target unavailable",
                    _ => "protected request failed",
                };
                return Err((
                    if status == 401 {
                        FleetFailureKind::PolicyDenied
                    } else {
                        kind
                    },
                    format!("protected Koi viewer HTTP {status}: {reason}"),
                ));
            }
            return Err((
                kind,
                format!(
                    "verified Koi HTTPS endpoint `{normalized_base}` returned HTTP {status}: {detail}"
                ),
            ));
        }

        serde_json::from_slice(body_bytes).map_err(|e| {
            (
                FleetFailureKind::InvalidResponse,
                format!(
                    "invalid JSON response from verified Koi HTTPS endpoint `{normalized_base}`: {e}"
                ),
            )
        })
    }
}

impl VerifiedHttpsTransport for KoiVerifiedTransport {
    fn post_exec_verified(
        &self,
        https_url: &str,
        cmd: &str,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<S2Response, S2Error> {
        let payload = serde_json::to_vec(&ExecRequest { cmd }).map_err(|e| {
            S2Error::Adapter(format!("failed to serialize verified exec request JSON: {e}"))
        })?;
        self.post_json_verified_classified(https_url, &payload, connect_timeout, read_timeout, None)
            .map_err(|(_, msg)| S2Error::Adapter(msg))
    }

    fn post_wire_query_verified(
        &self,
        https_url: &str,
        req: &VersionedWireQuery,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        let payload = serde_json::to_vec(req).map_err(|e| {
            (
                FleetFailureKind::QueryError,
                format!("failed to serialize verified wire_query request JSON: {e}"),
            )
        })?;
        self.post_json_verified_classified(https_url, &payload, connect_timeout, read_timeout, None)
    }
}

fn normalize_https_base_url(raw: &str) -> Result<String, S2Error> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.len() <= 8 || !trimmed[..8].eq_ignore_ascii_case("https://") {
        return Err(S2Error::Adapter(format!(
            "verified Koi HTTPS route `{raw}` must start with `https://`"
        )));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(S2Error::Adapter(format!(
            "verified Koi HTTPS route `{raw}` contains invalid whitespace or control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn split_curl_status_trailer(raw: &[u8]) -> Option<(&[u8], u16)> {
    let trimmed_end = if raw.ends_with(b"\r\n") {
        &raw[..raw.len() - 2]
    } else if raw.ends_with(b"\n") {
        &raw[..raw.len() - 1]
    } else {
        raw
    };
    let nl_pos = trimmed_end.iter().rposition(|&b| b == b'\n')?;
    let code_str = std::str::from_utf8(&trimmed_end[nl_pos + 1..]).ok()?.trim();
    let code = code_str.parse::<u16>().ok()?;
    Some((&trimmed_end[..nl_pos], code))
}

fn write_private_temp_pem(pem: &str) -> Result<PathBuf, S2Error> {
    let seq = CA_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let path = std::env::temp_dir().join(format!("s2-koi-web-root-{pid}-{seq}.pem"));

    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts.open(&path).map_err(|e| {
        S2Error::Adapter(format!(
            "failed to create Koi CA PEM cache file `{}`: {e}",
            path.display()
        ))
    })?;
    file.write_all(pem.as_bytes()).map_err(|e| {
        S2Error::Adapter(format!(
            "failed to write Koi CA PEM cache file `{}`: {e}",
            path.display()
        ))
    })?;
    Ok(path)
}

#[derive(Clone)]
enum TransportSlot {
    DefaultFromKoi(Option<Arc<dyn VerifiedHttpsTransport>>),
    Custom(Option<Arc<dyn VerifiedHttpsTransport>>),
}

impl TransportSlot {
    fn from_koi(koi: &KoiBridge) -> Self {
        if koi.is_enabled() {
            Self::DefaultFromKoi(Some(Arc::new(KoiVerifiedTransport::new(koi.clone()))))
        } else {
            Self::DefaultFromKoi(None)
        }
    }

    fn as_transport(&self) -> Option<&Arc<dyn VerifiedHttpsTransport>> {
        match self {
            Self::DefaultFromKoi(t) | Self::Custom(t) => t.as_ref(),
        }
    }

    const fn is_custom(&self) -> bool {
        matches!(self, Self::Custom(_))
    }
}

/// mDNS (`_s2._tcp.local.`) Gear-1 peer discovery + verified Koi HTTPS / ambient HTTP/1.1 Gear-2 execution provider.
#[derive(Clone)]
pub struct MdnsFleetProvider {
    browse_timeout: Duration,
    static_peers: Vec<String>,
    koi: KoiBridge,
    transport: TransportSlot,
    viewers: viewer::Config,
    exec_connect_timeout: Duration,
    exec_read_timeout: Duration,
}

impl fmt::Debug for MdnsFleetProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MdnsFleetProvider")
            .field("browse_timeout", &self.browse_timeout)
            .field("static_peers", &self.static_peers)
            .field("koi", &self.koi)
            .field("has_verified_transport", &self.transport.as_transport().is_some())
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

    /// Explicit opt-in for a direct CLI caller only. An HTTP or MCP server
    /// must not delegate its own local viewer capability to incoming clients.
    pub fn with_viewer_from_env(mut self) -> Self {
        self.viewers = viewer::from_env();
        self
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
            viewers: Ok(Vec::new()),
            exec_connect_timeout: REMOTE_EXEC_CONNECT_TIMEOUT,
            exec_read_timeout: REMOTE_EXEC_READ_TIMEOUT,
        }
    }

    /// Overrides the remote execution connect and read timeouts used by `remote_exec` and `remote_wire_query`.
    pub fn with_exec_timeouts(mut self, connect_timeout: Duration, read_timeout: Duration) -> Self {
        self.exec_connect_timeout = connect_timeout;
        self.exec_read_timeout = read_timeout;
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
        let mut signals = PeerSignals::from_card_and_koi(peer, ctx.as_ref());
        if self.viewers.is_err() {
            signals.https_url = None;
            signals.endpoint_ready = None;
            signals.assurance = TransportAssurance::Unavailable;
        } else if let Some(viewer) = self.viewer_for(&peer.id) {
            signals.https_url = ctx
                .as_ref()
                .and_then(|ctx| viewer.resolve_in(&self.koi, ctx).ok())
                .map(|origin| origin.url);
            signals.endpoint_ready = None;
            signals.assurance = if signals.https_url.is_some() {
                TransportAssurance::KoiVerified
            } else {
                TransportAssurance::Unavailable
            };
        }
        signals
    }

    fn viewer_for(&self, id: &str) -> Option<&viewer::Viewer> {
        let viewers = self.viewers.as_ref().ok()?;
        let key = id.to_ascii_lowercase();
        let i = viewers.binary_search_by(|v| v.target.cmp(&key)).ok()?;
        Some(&viewers[i])
    }

    /// Returns the configured mDNS browse window.
    pub const fn browse_timeout(&self) -> Duration {
        self.browse_timeout
    }

    /// Returns the configured static fallback peer URLs.
    pub fn static_peers(&self) -> &[String] {
        &self.static_peers
    }

    fn resolve_verified_https_route(&self, peer: &MachineCard) -> Result<String, S2Error> {
        let key = peer.id.trim().to_ascii_lowercase();

        if self.koi.is_enabled() {
            match self.koi.fetch_space_context() {
                Some(ctx) => {
                    if ctx.roster_stale || ctx.expired_or_revoked_set.contains(&key) {
                        return Err(S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: Koi trust or route has expired or been revoked (no downgrade to ambient HTTP)",
                            peer.id
                        )));
                    }
                    if !ctx.verified_set.contains(&key) {
                        return Err(S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: peer is no longer verified in Koi certmesh (no downgrade to ambient HTTP)",
                            peer.id
                        )));
                    }
                    let Some(live_url) = ctx.mesh_s2_urls.get(&key) else {
                        let snapshot = match ctx.remote_route_count {
                            None => "could not read Koi HTTPS route snapshot",
                            Some(0) => "Koi reports zero remote S² routes",
                            Some(_) => "no matching S² route in Koi's current remote routes",
                        };
                        let discovery = if peer.https_url.trim().is_empty() {
                            "no route at discovery"
                        } else {
                            "route present at discovery"
                        };
                        return Err(S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: {snapshot} ({discovery}, no downgrade to ambient HTTP)",
                            peer.id
                        )));
                    };
                    return normalize_https_base_url(live_url).map_err(|e| {
                        S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: {e} (no downgrade to ambient HTTP)",
                            peer.id
                        ))
                    });
                }
                None if !self.transport.is_custom() => {
                    return Err(S2Error::Adapter(format!(
                        "verified Koi HTTPS transport unavailable for `{}`: local Koi daemon is unreachable (no downgrade to ambient HTTP)",
                        peer.id
                    )));
                }
                None => {}
            }
        }

        let candidate = peer.https_url.trim();
        if candidate.is_empty() {
            return Err(S2Error::Adapter(format!(
                "verified Koi HTTPS transport unavailable for `{}`: missing `https://` route (no downgrade to ambient HTTP)",
                peer.id
            )));
        }
        normalize_https_base_url(candidate).map_err(|e| {
            S2Error::Adapter(format!(
                "verified Koi HTTPS transport unavailable for `{}`: {e} (no downgrade to ambient HTTP)",
                peer.id
            ))
        })
    }

    fn exec_verified(&self, peer: &MachineCard, cmd: &str, mutating: bool) -> Result<S2Response, S2Error> {
        let https_url = self.resolve_verified_https_route(peer).map_err(|err| {
            if mutating {
                S2Error::Adapter(format!(
                    "refusing remote mutation on `{}`: requires verified Koi HTTPS identity and route ({err})",
                    peer.id
                ))
            } else {
                err
            }
        })?;

        let Some(transport) = self.transport.as_transport() else {
            return if mutating {
                Err(S2Error::Adapter(format!(
                    "refusing remote mutation on `{}`: requires verified Koi HTTPS identity and route (no downgrade to ambient HTTP)",
                    peer.id
                )))
            } else {
                Err(S2Error::Adapter(format!(
                    "verified Koi HTTPS transport unavailable for `{}`: no verified HTTPS transport configured (no downgrade to ambient HTTP)",
                    peer.id
                )))
            };
        };

        transport
            .post_exec_verified(
                &https_url,
                cmd,
                self.exec_connect_timeout,
                self.exec_read_timeout,
            )
            .map_err(|err| {
                let msg = err.to_string();
                if msg.contains("verified Koi HTTPS") {
                    err
                } else {
                    S2Error::Adapter(format!(
                        "verified Koi HTTPS transport unavailable for `{}`: {msg}",
                        peer.id
                    ))
                }
            })
    }

    fn wire_query_verified(
        &self,
        peer: &MachineCard,
        req: &VersionedWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        let https_url = self
            .resolve_verified_https_route(peer)
            .map_err(|err| (FleetFailureKind::TransportError, err.to_string()))?;

        let Some(transport) = self.transport.as_transport() else {
            return Err((
                FleetFailureKind::TransportError,
                format!(
                    "verified Koi HTTPS transport unavailable for `{}`: no verified HTTPS transport configured (no downgrade to ambient HTTP)",
                    peer.id
                ),
            ));
        };

        transport
            .post_wire_query_verified(
                &https_url,
                req,
                self.exec_connect_timeout,
                self.exec_read_timeout,
            )
            .map_err(|(kind, msg)| {
                if msg.contains("verified Koi HTTPS") {
                    (kind, msg)
                } else {
                    (
                        kind,
                        format!(
                            "verified Koi HTTPS transport unavailable for `{}`: {msg}",
                            peer.id
                        ),
                    )
                }
            })
    }

    fn ordinary_cards(&self) -> BTreeMap<String, MachineCard> {
        let mut cards: BTreeMap<String, MachineCard> = BTreeMap::new();
        let mut seen_endpoints: HashSet<(String, u16)> = HashSet::new();

        // Gear-1: bounded interface-selected mDNS browse over `_s2._tcp.local.`.
        if !self.browse_timeout.is_zero() {
            browse_mdns_cards(&self.koi, self.browse_timeout, &mut cards, &mut seen_endpoints);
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

            let card_path = format!("{}/api/v1/s2?c=card", parsed.base_path);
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
                if ctx.verified_set.contains(&key) && !ctx.expired_or_revoked_set.contains(&key) {
                    card.trust = CardTrust::Verified;
                    card.https_url = ctx.mesh_s2_urls.get(&key).cloned().unwrap_or_default();
                } else {
                    card.trust = CardTrust::Ambient;
                    card.https_url.clear();
                }
            }
        }

        cards
    }
}

#[derive(Serialize)]
struct ExecRequest<'a> {
    cmd: &'a str,
}

impl FleetProvider for MdnsFleetProvider {
    fn local_fleet_id(&self) -> Option<String> {
        let (host, _) = self.koi.local_member()?;
        let label = host.split('.').nth(1)?;
        self.viewer_for(label).is_none().then(|| label.to_owned())
    }

    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        // Inventory has no per-host failure field. Never replace a missing
        // protected card with a less trusted advertisement.
        self.discover_for_query("all").map(|(cards, _)| cards)
    }

    fn discover_for_query(
        &self,
        target: &str,
    ) -> Result<(Vec<MachineCard>, Vec<s2_engine::FleetHostFailure>), S2Error> {
        let viewers = self
            .viewers
            .as_ref()
            .map_err(|e| S2Error::Adapter((*e).to_owned()))?;
        let all = target.eq_ignore_ascii_case("all") || target == "*";
        let selected: Vec<_> = if all {
            viewers.iter().collect()
        } else {
            self.viewer_for(target).into_iter().collect()
        };
        let mut cards = if !all && !selected.is_empty() {
            BTreeMap::new()
        } else {
            self.ordinary_cards()
        };
        // Remove every ordinary advertisement for a protected target before
        // attempting any protected exchanges, including when Koi is offline.
        for viewer in &selected {
            cards.remove(&viewer.target);
        }
        let mut failures = Vec::new();
        // Koi may have a current route even when this process received no
        // multicast cards. Fetch missing cards only through member IPC.
        if matches!(self.transport, TransportSlot::DefaultFromKoi(Some(_)))
            && (all || selected.is_empty())
            && let Some(ctx) = self.koi.fetch_space_context().filter(|ctx| !ctx.roster_stale)
        {
            let missing: Vec<_> = ctx.mesh_s2_urls.iter().filter(|(key, _)| {
                (all || key.eq_ignore_ascii_case(target))
                    && !key.eq_ignore_ascii_case(&ctx.summary.machine_name)
                    && ctx.verified_set.contains(*key)
                    && !cards.contains_key(*key)
                    && self.viewer_for(key).is_none()
            }).collect();
            let responses = viewer::bounded_map(&missing, |(key,url)| {
                let response = member::post(&self.koi,url,br#"{"cmd":"card"}"#,
                    self.exec_connect_timeout,self.exec_read_timeout)?;
                if let S2Response::Card(mut card) = response
                    && card.id.eq_ignore_ascii_case(key) {
                    card.trust = CardTrust::Verified;
                    card.https_url = (*url).clone();
                    Ok(card)
                } else {
                    Err((FleetFailureKind::InvalidResponse, "Koi member card identity mismatch".to_owned()))
                }
            });
            for ((name,_),result) in missing.into_iter().zip(responses) {
                match result {
                    Ok(card) => { cards.insert(name.clone(),card); }
                    Err((kind,error)) => failures.push(s2_engine::FleetHostFailure {host:name.clone(),kind,error}),
                }
            }
        }
        for result in viewer::discover(self, &selected, all) {
            match result {
                Ok(card) => {
                    cards.insert(card.id.to_ascii_lowercase(), card);
                }
                Err(failure) => failures.push(failure),
            }
        }
        Ok((cards.into_values().collect(), failures))
    }

    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
        if let Err(msg) = self.viewers {
            return Err(S2Error::Adapter(msg.to_owned()));
        }
        if let Some(viewer) = self.viewer_for(&peer.id) {
            return viewer
                .post(
                    &self.koi,
                    &ExecRequest { cmd },
                    self.exec_connect_timeout,
                    self.exec_read_timeout,
                )
                .map(|(response, _)| response)
                .map_err(|(_, reason)| S2Error::Adapter(reason));
        }
        let mutating = is_mutating_remote_cmd(cmd);

        // Rule 1: Live remote mutations ALWAYS require verified Koi HTTPS identity + route.
        if mutating {
            if peer.trust != CardTrust::Verified {
                return Err(S2Error::Adapter(format!(
                    "refusing remote mutation on `{}`: requires verified Koi HTTPS identity and route (no downgrade to ambient HTTP)",
                    peer.id
                )));
            }
            return self.exec_verified(peer, cmd, true);
        }

        // Rule 2: Verified peers ALWAYS route through verified Koi HTTPS (never silently downgrade to ambient HTTP).
        if peer.trust == CardTrust::Verified {
            return self.exec_verified(peer, cmd, false);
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

        http_client::http_post_json(
            host,
            port,
            "/api/v1/s2",
            &ExecRequest { cmd },
            self.exec_connect_timeout,
            self.exec_read_timeout,
        )
    }

    fn supports_wire_query(&self) -> bool {
        true
    }

    fn remote_wire_query(
        &self,
        peer: &MachineCard,
        req: &VersionedWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        if let Err(msg) = self.viewers {
            return Err((FleetFailureKind::TransportError, msg.to_owned()));
        }
        if let Some(viewer) = self.viewer_for(&peer.id) {
            return viewer
                .post(
                    &self.koi,
                    req,
                    self.exec_connect_timeout,
                    self.exec_read_timeout,
                )
                .map(|(response, _)| response);
        }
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
                format!("peer `{}` has port 0 and cannot be contacted over HTTP", peer.id),
            ));
        }

        http_client::http_post_json_classified(
            host,
            port,
            "/api/v1/s2",
            req,
            self.exec_connect_timeout,
            self.exec_read_timeout,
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
    koi: &KoiBridge,
    browse_timeout: Duration,
    cards: &mut BTreeMap<String, MachineCard>,
    seen_endpoints: &mut HashSet<(String, u16)>,
) {
    let Some(daemon) = advertise::browse_daemon(koi) else {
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
        && advertise::usable(IpAddr::V4(v4))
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
    info.get_addresses().iter().copied()
        .filter(|ip| advertise::usable(*ip))
        .min()
        .map(|ip| ip.to_string())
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
            storage_buses: vec!["nvme".into()],
            caps: vec!["dxgi_vram".into(), "win32_scm".into()],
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

                let (status_line, body_bytes) = if req.starts_with("GET /api/v1/s2?c=card ") {
                    (
                        "HTTP/1.1 200 OK",
                        serde_json::to_vec(&S2Response::Card(card_for_server.clone())).unwrap(),
                    )
                } else if req.starts_with("POST /api/v1/s2 ") {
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
        let provider = MdnsFleetProvider::with_config(Duration::from_millis(50), vec![mock_url])
            .with_koi_url(None);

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
    fn drop_unusable_destinations_without_aliasing_instance_names() {
        for addr in ["fe80::1", "169.254.3.9", "0.0.0.0", "ff02::fb", "127.0.0.1", "::ffff:169.254.1.2"] {
            let info = ServiceInfo::new(S2_MDNS_SERVICE_TYPE, "desk (2)", "desk-2.local.", addr, 7722, None).unwrap();
            assert!(service_info_to_card(&info).is_none());
        }
        assert_eq!(extract_instance_id("desk (2)._s2._tcp.local.", S2_MDNS_SERVICE_TYPE), "desk (2)");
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

    struct CountingHttpServer {
        port: u16,
        hits: Arc<std::sync::atomic::AtomicUsize>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl CountingHttpServer {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(&str) -> (u16, Vec<u8>) + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind counting server");
            let port = listener.local_addr().expect("counting addr").port();
            listener
                .set_nonblocking(true)
                .expect("nonblocking counting listener");

            let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let hits_c = Arc::clone(&hits);
            let stop_c = Arc::clone(&stop);

            let handle = thread::spawn(move || {
                while !stop_c.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let req = read_http_request(&mut stream);
                            if req.is_empty() {
                                continue;
                            }
                            hits_c.fetch_add(1, Ordering::AcqRel);
                            let (status, body) = handler(&req);
                            let reason = match status {
                                200 => "OK",
                                404 => "Not Found",
                                _ => "Error",
                            };
                            let mut raw = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .into_bytes();
                            raw.extend_from_slice(&body);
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
                port,
                hits,
                stop,
                handle: Some(handle),
            }
        }

        fn hit_count(&self) -> usize {
            self.hits.load(Ordering::Acquire)
        }
    }

    impl Drop for CountingHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    struct RecordingVerifiedTransport {
        calls: Mutex<Vec<(String, String)>>,
        fail_with: Option<String>,
    }

    impl RecordingVerifiedTransport {
        fn succeeding() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_with: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_with: Some(msg.to_owned()),
            }
        }

        fn recorded_calls(&self) -> Vec<(String, String)> {
            self.calls.lock().expect("lock calls").clone()
        }
    }

    impl VerifiedHttpsTransport for RecordingVerifiedTransport {
        fn post_exec_verified(
            &self,
            https_url: &str,
            cmd: &str,
            _connect_timeout: Duration,
            _read_timeout: Duration,
        ) -> Result<S2Response, S2Error> {
            self.calls
                .lock()
                .expect("lock calls")
                .push((https_url.to_owned(), cmd.to_owned()));
            if let Some(ref err) = self.fail_with {
                return Err(S2Error::Adapter(err.clone()));
            }
            Ok(S2Response::ScalarCount {
                domain: "verified_https".to_owned(),
                count: 1,
            })
        }
    }

    #[test]
    fn is_mutating_remote_cmd_distinguishes_live_mutations_from_reads_and_dry_runs() {
        // Live mutating commands -> true
        assert!(is_mutating_remote_cmd("service sshd restart"));
        assert!(is_mutating_remote_cmd("service sshd start"));
        assert!(is_mutating_remote_cmd("service sshd stop"));
        assert!(is_mutating_remote_cmd("service sshd enable"));
        assert!(is_mutating_remote_cmd("service sshd disable"));
        assert!(is_mutating_remote_cmd("this service sshd restart"));
        assert!(is_mutating_remote_cmd("set system.audio.volume 50"));
        assert!(is_mutating_remote_cmd("set custom.remote.flag on"));
        assert!(is_mutating_remote_cmd("run system.power.reboot"));
        assert!(is_mutating_remote_cmd("run custom.remote.action"));
        assert!(is_mutating_remote_cmd("memory also service sshd restart"));
        assert!(is_mutating_remote_cmd("doctor then set system.audio.volume 40"));

        // Dry-run commands -> false
        assert!(!is_mutating_remote_cmd("service sshd restart --dry-run"));
        assert!(!is_mutating_remote_cmd("set system.audio.volume 50 --dry-run"));
        assert!(!is_mutating_remote_cmd("set custom.remote.flag on --dry-run"));
        assert!(!is_mutating_remote_cmd("run system.power.reboot --dry-run"));
        assert!(!is_mutating_remote_cmd("run custom.remote.action --dry-run"));
        assert!(!is_mutating_remote_cmd("service sshd restart --dry-run then memory"));

        // Read-only queries -> false
        for ro in [
            "this",
            "doctor",
            "card",
            "memory",
            "this memory count",
            "storage",
            "devices",
            "services",
            "service sshd",
            "processes",
            "sockets",
            "metrics",
            "setup",
            "get system.audio.volume",
            "describe",
            "describe memory",
            "help",
            "ask \"gpu vram\"",
            "snapshot",
        ] {
            assert!(!is_mutating_remote_cmd(ro), "`{ro}` must be read-only");
        }
    }

    #[test]
    fn verified_peer_routes_strictly_through_verified_https_transport_without_ambient_http() {
        let ambient_server = CountingHttpServer::start(|_| {
            (
                200,
                serde_json::to_vec(&S2Response::ScalarCount {
                    domain: "ambient_http".to_owned(),
                    count: 99,
                })
                .unwrap(),
            )
        });

        let mut peer = sample_card("gpu-rig-02", 0);
        peer.address = "127.0.0.1".to_owned();
        peer.port = u64::from(ambient_server.port);
        peer.trust = CardTrust::Verified;
        peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

        let transport = Arc::new(RecordingVerifiedTransport::succeeding());
        let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
            .with_koi_url(None)
            .with_verified_transport(Some(Arc::clone(&transport) as Arc<dyn VerifiedHttpsTransport>));

        let read_resp = provider
            .remote_exec(&peer, "memory")
            .expect("verified read should succeed over verified HTTPS");
        assert_eq!(
            read_resp,
            S2Response::ScalarCount {
                domain: "verified_https".to_owned(),
                count: 1,
            }
        );

        let mut_resp = provider
            .remote_exec(&peer, "service sshd restart")
            .expect("verified mutation should succeed over verified HTTPS");
        assert_eq!(
            mut_resp,
            S2Response::ScalarCount {
                domain: "verified_https".to_owned(),
                count: 1,
            }
        );

        assert_eq!(
            transport.recorded_calls(),
            vec![
                (
                    "https://s2.gpu-rig-02.internal".to_owned(),
                    "memory".to_owned()
                ),
                (
                    "https://s2.gpu-rig-02.internal".to_owned(),
                    "service sshd restart".to_owned()
                ),
            ]
        );
        assert_eq!(
            ambient_server.hit_count(),
            0,
            "verified peer must NEVER touch ambient HTTP"
        );
    }

    #[test]
    fn verified_peer_transport_failure_never_silently_downgrades_to_ambient_http() {
        let ambient_server = CountingHttpServer::start(|_| {
            (
                200,
                serde_json::to_vec(&S2Response::ScalarCount {
                    domain: "ambient_http".to_owned(),
                    count: 99,
                })
                .unwrap(),
            )
        });

        let mut peer = sample_card("gpu-rig-02", 0);
        peer.address = "127.0.0.1".to_owned();
        peer.port = u64::from(ambient_server.port);
        peer.trust = CardTrust::Verified;
        peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

        // Case 1: TLS / connection failure on VerifiedHttpsTransport
        let failing_transport = Arc::new(RecordingVerifiedTransport::failing(
            "TLS certificate expired",
        ));
        let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
            .with_koi_url(None)
            .with_verified_transport(Some(
                Arc::clone(&failing_transport) as Arc<dyn VerifiedHttpsTransport>
            ));

        let err = provider
            .remote_exec(&peer, "memory")
            .expect_err("failed verified HTTPS must return error, not downgrade");
        assert!(
            err.to_string().contains("verified Koi HTTPS transport unavailable"),
            "unexpected error: {err}"
        );
        assert!(
            err.to_string().contains("TLS certificate expired"),
            "unexpected error: {err}"
        );
        assert_eq!(failing_transport.recorded_calls().len(), 1);
        assert_eq!(
            ambient_server.hit_count(),
            0,
            "failed verified HTTPS must make ZERO ambient HTTP calls"
        );

        // Case 2: Verified peer with missing https_url
        let mut missing_route_peer = peer.clone();
        missing_route_peer.https_url.clear();
        let err_missing = provider
            .remote_exec(&missing_route_peer, "memory")
            .expect_err("verified peer without https_url must fail explicitly");
        assert!(
            err_missing.to_string().contains("no downgrade to ambient HTTP"),
            "unexpected error: {err_missing}"
        );
        assert_eq!(ambient_server.hit_count(), 0);

        // Case 3: Absent/disabled Koi (no verified transport configured)
        let no_koi_provider =
            MdnsFleetProvider::with_config(Duration::ZERO, vec![]).with_koi_url(None);
        let err_no_koi = no_koi_provider
            .remote_exec(&peer, "memory")
            .expect_err("verified peer with Koi disabled must not downgrade to ambient HTTP");
        assert!(
            err_no_koi.to_string().contains("no downgrade to ambient HTTP"),
            "unexpected error: {err_no_koi}"
        );
        assert_eq!(ambient_server.hit_count(), 0);
    }

    #[test]
    fn verified_peer_expired_trust_and_route_change_never_downgrade_to_ambient_http() {
        let ambient_server = CountingHttpServer::start(|_| {
            (
                200,
                serde_json::to_vec(&S2Response::ScalarCount {
                    domain: "ambient_http".to_owned(),
                    count: 99,
                })
                .unwrap(),
            )
        });

        // Mutable Koi fixture state:
        // 0 = verified with old route
        // 1 = route changed to new https URL
        // 2 = route removed
        // 3 = machine trust revoked/expired
        let mode = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mode_c = Arc::clone(&mode);

        let koi_server = CountingHttpServer::start(move |req| {
            let phase = mode_c.load(Ordering::Acquire);
            if req.starts_with("GET /v1/status ") {
                (200, br#"{"version":"0.1.0-dev.0"}"#.to_vec())
            } else if req.starts_with("GET /v1/certmesh/https-info ") {
                if phase == 4 {
                    return (503, b"temporarily unavailable".to_vec());
                }
                let body = match phase {
                    5 => r#"{"active":true,"machine_name":"ctrl","mesh_routes":[{"prefix":"s2","machine":"other","url":"https://s2.other.internal"}]}"#,
                    0 => r#"{"active":true,"space_name":"lab","suffix":"internal","machine_name":"ctrl","routes":[],"mesh_routes":[{"prefix":"s2","machine":"gpu-rig-02","url":"https://s2.gpu-rig-02.internal","address":"192.168.1.180"}]}"#,
                    1 => r#"{"active":true,"space_name":"lab","suffix":"internal","machine_name":"ctrl","routes":[],"mesh_routes":[{"prefix":"s2","machine":"gpu-rig-02","url":"https://s2.gpu-rig-02-v2.internal","address":"192.168.1.180"}]}"#,
                    _ => r#"{"active":true,"space_name":"lab","suffix":"internal","machine_name":"ctrl","routes":[],"mesh_routes":[]}"#,
                };
                (200, body.as_bytes().to_vec())
            } else if req.starts_with("POST /v1/query ") {
                if req.contains("\"machines\"") {
                    let body = if phase == 3 {
                        r#"{"value":[{"machine_key_id":"mk_gpu2","name":"gpu-rig-02","is_local":false,"state":"expired"}]}"#
                    } else {
                        r#"{"value":[{"machine_key_id":"mk_gpu2","name":"gpu-rig-02","is_local":false,"state":"member"}]}"#
                    };
                    (200, body.as_bytes().to_vec())
                } else {
                    (200, br#"{"value":[]}"#.to_vec())
                }
            } else {
                (404, br#"{"error":"not found"}"#.to_vec())
            }
        });

        let mut peer = sample_card("gpu-rig-02", 0);
        peer.address = "127.0.0.1".to_owned();
        peer.port = u64::from(ambient_server.port);
        peer.trust = CardTrust::Verified;
        peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

        let transport = Arc::new(RecordingVerifiedTransport::succeeding());
        let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
            .with_koi_url(Some(format!("http://127.0.0.1:{}", koi_server.port)))
            .with_verified_transport(Some(Arc::clone(&transport) as Arc<dyn VerifiedHttpsTransport>));

        // Phase 1: Route changed -> must follow the fresh verified HTTPS route, never ambient HTTP.
        mode.store(1, Ordering::Release);
        provider
            .remote_exec(&peer, "doctor")
            .expect("route change to new verified HTTPS URL should succeed");
        assert_eq!(
            transport.recorded_calls(),
            vec![(
                "https://s2.gpu-rig-02-v2.internal".to_owned(),
                "doctor".to_owned()
            )]
        );

        // Phase 2: Route removed -> must fail explicitly, ZERO transport or ambient calls.
        mode.store(2, Ordering::Release);
        let removed_err = provider
            .remote_exec(&peer, "doctor")
            .expect_err("removed route must fail explicitly");
        assert!(
            removed_err.to_string().contains("zero remote S² routes")
                && removed_err.to_string().contains("route present at discovery"),
            "unexpected error: {removed_err}"
        );
        assert_eq!(transport.recorded_calls().len(), 1);

        for (phase, expected) in [
            (4, "could not read Koi HTTPS route snapshot"),
            (5, "no matching S² route"),
        ] {
            mode.store(phase, Ordering::Release);
            let mut missing = peer.clone();
            missing.https_url.clear();
            let msg = provider.remote_exec(&missing, "doctor").unwrap_err().to_string();
            assert!(msg.contains(expected) && msg.contains("no route at discovery"), "{msg}");
        }

        // Phase 3: Trust expired -> must fail explicitly for both reads and mutations, ZERO ambient calls.
        mode.store(3, Ordering::Release);
        let expired_err = provider
            .remote_exec(&peer, "service sshd restart")
            .expect_err("expired trust must reject remote mutation");
        assert!(
            expired_err.to_string().contains("expired or been revoked"),
            "unexpected error: {expired_err}"
        );
        assert_eq!(transport.recorded_calls().len(), 1);
        assert_eq!(
            ambient_server.hit_count(),
            0,
            "expired trust / route changes must NEVER downgrade to ambient HTTP"
        );
    }

    #[test]
    fn unavailable_viewer_preserves_other_results_and_never_uses_another_transport() {
        use s2_engine::{FixtureAdapter, S2Engine};
        let ambient = CountingHttpServer::start(|req| {
            assert!(!req.to_lowercase().contains("authorization:"));
            let response = if req.starts_with("GET ") {
                S2Response::Card(sample_card("other", 0))
            } else {
                S2Response::ScalarCount {
                    domain: "metrics".into(),
                    count: 1,
                }
            };
            (200, serde_json::to_vec(&response).unwrap())
        });
        let transport = Arc::new(RecordingVerifiedTransport::succeeding());
        let mut provider = MdnsFleetProvider::with_config(
            Duration::ZERO,
            vec![format!("http://127.0.0.1:{}", ambient.port)],
        )
        .with_koi_url(None)
        .with_verified_transport(Some(transport.clone()));
        provider.viewers = Ok(vec![viewer::Viewer::new(
            "https://s2.node.via.desk.lab.internal/",
            PathBuf::new(),
        )]);
        let mut peer = sample_card("NODE", 0);
        peer.address = "127.0.0.1".into();
        peer.port = u64::from(ambient.port);
        peer.https_url = "https://s2.node.lab.internal".into();
        for trust in [CardTrust::Ambient, CardTrust::Verified] {
            peer.trust = trust;
            assert!(provider.remote_exec(&peer, "doctor").is_err());
            assert!(
                provider
                    .remote_wire_query(
                        &peer,
                        &VersionedWireQuery::new("metrics", None, Default::default(), false)
                    )
                    .is_err()
            );
            assert_eq!(
                provider.peer_signals(&peer).assurance,
                TransportAssurance::Unavailable
            );
        }
        let engine = S2Engine::with_fleet(Arc::new(FixtureAdapter), Arc::new(provider));
        for (cmd, expected) in [("lan/node metrics", 0), ("lan/all metrics", 1)] {
            let S2Response::FleetResult {
                results, failures, ..
            } = engine.execute_str(cmd).unwrap()
            else {
                panic!("expected fleet response")
            };
            assert_eq!(results.len(), expected);
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0].host, "node");
            if expected == 0 {
                assert_eq!(ambient.hit_count(), 0);
            } else {
                assert_eq!(results[0].host, "other");
            }
        }
        assert_eq!(ambient.hit_count(), 2);
        assert!(transport.recorded_calls().is_empty());
    }

    #[test]
    fn ambient_peer_rejects_live_mutations_but_allows_dry_run_and_read_only_without_koi() {
        let peer_card = sample_card("standalone-box", 0);
        let card_for_server = peer_card.clone();

        let ambient_server = CountingHttpServer::start(move |req| {
            if req.starts_with("GET /api/v1/s2?c=card ") {
                (
                    200,
                    serde_json::to_vec(&S2Response::Card(card_for_server.clone())).unwrap(),
                )
            } else if req.starts_with("POST /api/v1/s2 ") {
                (
                    200,
                    serde_json::to_vec(&S2Response::ScalarCount {
                        domain: "ambient_ok".to_owned(),
                        count: 7,
                    })
                    .unwrap(),
                )
            } else {
                (404, br#"{"error":"not found"}"#.to_vec())
            }
        });

        let static_url = format!("http://127.0.0.1:{}", ambient_server.port);
        let provider =
            MdnsFleetProvider::with_config(Duration::ZERO, vec![static_url]).with_koi_url(None);

        let cards = provider
            .discover_cards()
            .expect("standalone discovery without Koi should succeed");
        let peer = cards
            .iter()
            .find(|c| c.id == "standalone-box")
            .expect("standalone peer discovered");
        assert_eq!(peer.trust, CardTrust::Ambient);
        assert!(peer.https_url.is_empty());

        let hits_after_discover = ambient_server.hit_count();
        assert_eq!(hits_after_discover, 1);

        // Live mutation against Ambient peer MUST be rejected with ZERO HTTP requests sent!
        for mut_cmd in [
            "service sshd restart",
            "set system.audio.volume 50",
            "run system.power.reboot",
        ] {
            let err = provider
                .remote_exec(peer, mut_cmd)
                .expect_err("live mutation on ambient peer must be refused");
            assert!(
                err.to_string().contains("refusing remote mutation"),
                "unexpected error for `{mut_cmd}`: {err}"
            );
            assert!(
                err.to_string().contains("no downgrade to ambient HTTP"),
                "unexpected error for `{mut_cmd}`: {err}"
            );
        }
        assert_eq!(
            ambient_server.hit_count(),
            hits_after_discover,
            "rejected ambient mutations must send ZERO HTTP calls"
        );

        // Dry-run and read-only queries against Ambient peer succeed cleanly without Koi.
        let dry_resp = provider
            .remote_exec(peer, "service sshd restart --dry-run")
            .expect("dry-run on ambient peer should succeed");
        assert_eq!(
            dry_resp,
            S2Response::ScalarCount {
                domain: "ambient_ok".to_owned(),
                count: 7,
            }
        );

        let read_resp = provider
            .remote_exec(peer, "memory")
            .expect("read-only query on ambient peer should succeed");
        assert_eq!(
            read_resp,
            S2Response::ScalarCount {
                domain: "ambient_ok".to_owned(),
                count: 7,
            }
        );
        assert_eq!(ambient_server.hit_count(), hits_after_discover + 2);
    }

    #[test]
    fn default_koi_verified_transport_reports_explicit_boundary_when_koi_ca_unavailable() {
        let ambient_server = CountingHttpServer::start(|_| {
            (
                200,
                serde_json::to_vec(&S2Response::ScalarCount {
                    domain: "ambient_http".to_owned(),
                    count: 99,
                })
                .unwrap(),
            )
        });

        let mut peer = sample_card("gpu-rig-02", 0);
        peer.address = "127.0.0.1".to_owned();
        peer.port = u64::from(ambient_server.port);
        peer.trust = CardTrust::Verified;
        peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

        // Point Koi to an unreachable port with the default KoiVerifiedTransport.
        let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
            .with_koi_url(Some("http://127.0.0.1:1".to_owned()));

        let err = provider
            .remote_exec(&peer, "memory")
            .expect_err("unreachable Koi must fail explicitly for verified peer");
        assert!(
            err.to_string().contains("verified Koi HTTPS transport unavailable"),
            "unexpected error: {err}"
        );
        assert_eq!(
            ambient_server.hit_count(),
            0,
            "unreachable Koi must NEVER fall back to ambient HTTP for verified peer"
        );

        // An unavailable membership snapshot must fail before opening IPC.
        let no_ca_koi = CountingHttpServer::start(|_| {
            (503, br#"{"error":"no Certmesh web root is active"}"#.to_vec())
        });
        let transport = KoiVerifiedTransport::new(KoiBridge::new(Some(format!(
            "http://127.0.0.1:{}",
            no_ca_koi.port
        ))));
        let ca_err = transport
            .post_exec_verified(
                "https://s2.gpu-rig-02.internal",
                "memory",
                Duration::from_secs(1),
                Duration::from_secs(1),
            )
            .expect_err("missing membership must return explicit error");
        assert!(
            ca_err.to_string().contains("member"),
            "unexpected CA error: {ca_err}"
        );
    }

    #[test]
    fn s2_04_structured_wire_query_transport_and_failure_classification() {
        let server = CountingHttpServer::start(|req| {
            if !req.starts_with("POST /api/v1/s2 ") {
                return (404, b"{}".to_vec());
            }
            let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            let parsed: serde_json::Value =
                serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
            let version = parsed.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
            let domain = parsed.get("domain").and_then(|v| v.as_str()).unwrap_or("");

            if version != u64::from(s2_spec::WIRE_QUERY_PROTOCOL_VERSION) {
                return (
                    426,
                    serde_json::json!({
                        "kind": "unsupported_version",
                        "error": format!("unsupported wire query protocol version {version}"),
                        "hint": "use version 1"
                    })
                    .to_string()
                    .into_bytes(),
                );
            }

            match domain {
                "empty_ok" => (
                    200,
                    serde_json::to_vec(&S2Response::QueryResult {
                        domain: "memory".into(),
                        archetype: "Pool & Claims".into(),
                        count: 0,
                        total_unfiltered: 2,
                        rows: Vec::new(),
                        details: false,
                        evidence: None,
                        applied_wire_query: Default::default(),
                    })
                    .unwrap(),
                ),
                "memory" => (
                    200,
                    serde_json::to_vec(&S2Response::QueryResult {
                        domain: "memory".into(),
                        archetype: "Pool & Claims".into(),
                        count: 1,
                        total_unfiltered: 1,
                        rows: vec![serde_json::json!({"id": "vram-0", "medium": "vram"})],
                        details: false,
                        evidence: None,
                        applied_wire_query: Default::default(),
                    })
                    .unwrap(),
                ),
                "policy_denied" => (
                    403,
                    serde_json::json!({
                        "kind": "policy_denied",
                        "error": "caller in lan ring is not permitted"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                "cap_unavail" => (
                    501,
                    serde_json::json!({
                        "kind": "capability_unavailable",
                        "error": "display capture unavailable"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                "bad_query" => (
                    400,
                    serde_json::json!({
                        "kind": "query",
                        "error": "unknown field bogus"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                "malformed_json" => (200, b"{not valid json".to_vec()),
                _ => (404, b"{}".to_vec()),
            }
        });

        let mut peer = sample_card("wire-peer", 0);
        peer.address = "127.0.0.1".into();
        peer.port = u64::from(server.port);
        peer.trust = CardTrust::Ambient;

        let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
            .with_koi_url(None)
            .with_exec_timeouts(Duration::from_secs(3), Duration::from_millis(150));
        assert!(provider.supports_wire_query());

        // 1. Valid version 1 query -> Ok(QueryResult)
        let ok_req = VersionedWireQuery::new("memory", None, Default::default(), false);
        let ok_resp = provider
            .remote_wire_query(&peer, &ok_req)
            .expect("v1 wire query should succeed");
        assert!(matches!(ok_resp, S2Response::QueryResult { count: 1, .. }));

        // 2. Successful empty result (`rows: []`) -> Ok(QueryResult { rows: [] }), NEVER a failure!
        let empty_req = VersionedWireQuery::new("empty_ok", None, Default::default(), false);
        let empty_resp = provider
            .remote_wire_query(&peer, &empty_req)
            .expect("empty QueryResult must succeed, never fail");
        assert!(matches!(
            empty_resp,
            S2Response::QueryResult { rows, count: 0, .. } if rows.is_empty()
        ));

        // 3. Unsupported version (99) -> HTTP 426 -> FleetFailureKind::UnsupportedVersion
        let mut bad_ver = VersionedWireQuery::new("memory", None, Default::default(), false);
        bad_ver.version = 99;
        let (kind, _) = provider
            .remote_wire_query(&peer, &bad_ver)
            .expect_err("version 99 must fail");
        assert_eq!(kind, FleetFailureKind::UnsupportedVersion);

        // 4. HTTP 403 -> FleetFailureKind::PolicyDenied
        let denied_req = VersionedWireQuery::new("policy_denied", None, Default::default(), false);
        let (kind, _) = provider
            .remote_wire_query(&peer, &denied_req)
            .expect_err("403 must fail");
        assert_eq!(kind, FleetFailureKind::PolicyDenied);

        // 5. HTTP 501 -> FleetFailureKind::CapabilityUnavailable
        let cap_req = VersionedWireQuery::new("cap_unavail", None, Default::default(), false);
        let (kind, _) = provider
            .remote_wire_query(&peer, &cap_req)
            .expect_err("501 must fail");
        assert_eq!(kind, FleetFailureKind::CapabilityUnavailable);

        // 6. HTTP 400 -> FleetFailureKind::QueryError
        let q_req = VersionedWireQuery::new("bad_query", None, Default::default(), false);
        let (kind, _) = provider
            .remote_wire_query(&peer, &q_req)
            .expect_err("400 must fail");
        assert_eq!(kind, FleetFailureKind::QueryError);

        // 7. Malformed JSON -> FleetFailureKind::InvalidResponse
        let bad_json_req =
            VersionedWireQuery::new("malformed_json", None, Default::default(), false);
        let (kind, _) = provider
            .remote_wire_query(&peer, &bad_json_req)
            .expect_err("malformed json must fail");
        assert_eq!(kind, FleetFailureKind::InvalidResponse);

        // 8. Timeout against stalled local TCP listener -> FleetFailureKind::Timeout
        let stall_listener = TcpListener::bind("127.0.0.1:0").expect("bind stall listener");
        let stall_port = stall_listener.local_addr().unwrap().port();
        let stall_thread = thread::spawn(move || {
            if let Ok((_stream, _)) = stall_listener.accept() {
                thread::sleep(Duration::from_millis(600));
            }
        });
        let mut stall_peer = peer.clone();
        stall_peer.port = u64::from(stall_port);
        let (kind, _) = provider
            .remote_wire_query(&stall_peer, &ok_req)
            .expect_err("stalled peer must time out");
        assert_eq!(kind, FleetFailureKind::Timeout);
        let _ = stall_thread.join();

        // 9. Unreachable closed port -> FleetFailureKind::Unreachable
        let closed_listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let mut dead_peer = peer.clone();
        dead_peer.port = u64::from(closed_port);
        let (kind, _) = provider
            .remote_wire_query(&dead_peer, &ok_req)
            .expect_err("closed port must fail");
        assert_eq!(kind, FleetFailureKind::Unreachable);
    }

    #[test]
    fn s2_04_verified_peer_wire_query_uses_verified_https_without_downgrade() {
        struct WireVerifiedTransport {
            calls: Mutex<Vec<(String, VersionedWireQuery)>>,
        }

        impl VerifiedHttpsTransport for WireVerifiedTransport {
            fn post_exec_verified(
                &self,
                _https_url: &str,
                _cmd: &str,
                _connect_timeout: Duration,
                _read_timeout: Duration,
            ) -> Result<S2Response, S2Error> {
                unreachable!("should call post_wire_query_verified")
            }

            fn post_wire_query_verified(
                &self,
                https_url: &str,
                req: &VersionedWireQuery,
                _connect_timeout: Duration,
                _read_timeout: Duration,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                self.calls
                    .lock()
                    .unwrap()
                    .push((https_url.to_owned(), req.clone()));
                Ok(S2Response::ScalarCount {
                    domain: req.domain.clone(),
                    count: 2,
                })
            }
        }

        let ambient_server = CountingHttpServer::start(|_| {
            (
                200,
                serde_json::to_vec(&S2Response::ScalarCount {
                    domain: "ambient".into(),
                    count: 99,
                })
                .unwrap(),
            )
        });

        let mut peer = sample_card("verified-wire-peer", 0);
        peer.address = "127.0.0.1".into();
        peer.port = u64::from(ambient_server.port);
        peer.trust = CardTrust::Verified;
        peer.https_url = "https://s2.verified-wire-peer.internal".into();

        let transport = Arc::new(WireVerifiedTransport {
            calls: Mutex::new(Vec::new()),
        });
        let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
            .with_koi_url(None)
            .with_verified_transport(Some(Arc::clone(&transport) as Arc<dyn VerifiedHttpsTransport>));

        let req = VersionedWireQuery::new("memory", None, Default::default(), false);
        let resp = provider
            .remote_wire_query(&peer, &req)
            .expect("verified wire_query should succeed over verified HTTPS");
        assert_eq!(
            resp,
            S2Response::ScalarCount {
                domain: "memory".into(),
                count: 2,
            }
        );
        assert_eq!(transport.calls.lock().unwrap().len(), 1);
        assert_eq!(
            ambient_server.hit_count(),
            0,
            "verified wire_query must NEVER touch ambient HTTP"
        );
    }
}
