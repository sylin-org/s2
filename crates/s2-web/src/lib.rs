#![forbid(unsafe_code)]

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, Query, State, rejection::JsonRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use linqr_codec::wire::{cbor, protobuf};
use linqr_wire::WireQuery;
use s2_engine::{
    ActiveTapSummary, CodecDescriptor, DisplayWatchTarget, HardwareAccel, HotCodecStats,
    MediaPipelineSubscription, PipelineSource, PipelineSpec, S2Command, S2Engine, S2Error,
    S2OutputFormat, S2Response, WatchSpec, WireFormat, default_pipeline_audio_gain,
    default_pipeline_video_interval, parse_command_str, parse_console_watch_query_str,
    parse_display_watch_query_str, parse_domain_query_str, parse_duration,
    parse_fleet_scope_prefix, parse_namespace_watch_query_str, parse_pipeline_query_str,
    parse_spectrum_watch_query_str, parse_watch_query_str, parse_workload_bool,
    parse_workload_max_age_secs, s2_codec,
};
use s2_spec::{
    AudioChannelLayout, AudioDirection, CanonicalDomain, CapabilityPolicy, DisplayCaptureOptions,
    DisplayColorMode, DisplayCompression, KoiSpaceSummary, NamespacePath, NamespaceRule,
    NamespaceValue, PolicyDenial, PolicyPosture, PolicyVerb, SetupCategory, SpectrumOptions,
    StreamEventKind, TrustRing, WorkloadProfile, WorkloadSpec, parse_capacity_mb,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const INDEX_HTML: &str = include_str!("../ui/index.html");
const STYLES_CSS: &str = include_str!("../ui/styles.css");
const KIT_CSS: &str = include_str!("../ui/kit/kit.css");
const SETTINGS_JS: &str = include_str!("../ui/kit/settings.js");
const APP_JS: &str = include_str!("../ui/app.js");
const MASCOT_PNG: &[u8] = include_bytes!("../ui/assets/s2-mascot.png");

/// Configuration options for the S² Web Adapter server.
#[derive(Clone, Copy, Debug, Default)]
pub struct ServeOptions {
    pub read_only: bool,
    pub initial_locked: bool,
}

#[derive(Clone)]
struct AppState {
    engine: Arc<S2Engine>,
    opts: ServeOptions,
    locked: Arc<AtomicBool>,
}

impl AppState {
    fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Acquire)
    }

    fn is_effective_read_only(&self) -> bool {
        self.opts.read_only || self.is_locked()
    }

    fn mutation_blocked_error(&self) -> ApiError {
        if self.opts.read_only {
            ApiError::read_only()
        } else {
            ApiError::locked()
        }
    }
}

/// Builds the Axum router serving the self-describing Web Console, REST API, and SSE Watch streams
/// using default [`ServeOptions`].
pub fn build_router(engine: Arc<S2Engine>) -> axum::Router {
    build_router_with_options(engine, ServeOptions::default())
}

/// Builds the Axum router with explicit [`ServeOptions`] (such as `--read-only` telemetry mode).
pub fn build_router_with_options(engine: Arc<S2Engine>, opts: ServeOptions) -> axum::Router {
    let state = AppState {
        engine,
        opts,
        locked: Arc::new(AtomicBool::new(opts.read_only || opts.initial_locked)),
    };
    axum::Router::new()
        .route("/", get(root_handler))
        .route("/ui/styles.css", get(styles_css_handler))
        .route("/ui/kit/kit.css", get(kit_css_handler))
        .route("/ui/kit/settings.js", get(settings_js_handler))
        .route("/ui/app.js", get(app_js_handler))
        .route("/ui/assets/s2-mascot.png", get(mascot_png_handler))
        .route("/api", get(help_handler))
        .route("/api/help", get(help_handler))
        .route("/api/v1/s2", get(s2_v1_get_handler).post(s2_v1_post_handler))
        .route("/api/describe", get(describe_overview_handler))
        .route("/api/describe/codec", get(describe_codec_handler))
        .route("/api/describe/proto/{*entity}", get(describe_proto_handler))
        .route("/api/describe/{domain}", get(describe_domain_handler))
        .route("/api/ask", get(ask_get_handler).post(ask_post_handler))
        .route("/api/this", get(this_handler))
        .route("/api/this/card", get(card_handler))
        .route("/api/this/doctor", get(doctor_handler))
        .route("/api/this/setup", get(setup_handler))
        .route("/api/this/capabilities", get(capabilities_handler))
        .route(
            "/api/this/ns/{*path}",
            get(namespace_get_handler)
                .put(namespace_put_handler)
                .post(namespace_post_handler),
        )
        .route("/api/this/{domain}", get(domain_query_handler))
        .route("/api/this/{domain}/{key}", get(domain_point_lookup_handler))
        .route("/api/lan", get(lan_query_handler))
        .route("/api/lan/cards", get(lan_query_handler))
        .route("/api/lan/suitable", get(lan_suitable_handler))
        .route("/api/lan/wol", get(lan_wol_handler))
        .route("/api/lan/{target}/tile", get(lan_tile_handler))
        .route("/api/lan/{target}/exec", post(lan_exec_handler))
        .route("/api/lan/{target}/wake", post(lan_wake_handler))
        .route("/api/koi", get(koi_handler))
        .route("/api/policy", get(policy_get_handler).put(policy_put_handler))
        .route("/api/explain/{target}", get(explain_handler))
        .route("/api/exec", post(exec_handler))
        .route("/api/query/{domain}", post(wire_query_handler))
        .route("/api/watch/{*domain}", get(watch_handler))
        .route("/mcp", post(mcp_handler))
        .with_state(state)
}

/// Binds a TCP listener on `addr` and serves the S² Web Ingest Adapter with default [`ServeOptions`].
pub async fn serve(engine: Arc<S2Engine>, addr: SocketAddr) -> Result<(), std::io::Error> {
    serve_with_options(engine, addr, ServeOptions::default()).await
}

/// Binds a TCP listener on `addr` and serves the S² Web Ingest Adapter with explicit [`ServeOptions`].
pub async fn serve_with_options(
    engine: Arc<S2Engine>,
    addr: SocketAddr,
    opts: ServeOptions,
) -> Result<(), std::io::Error> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let info = engine.adapter_info();
    let mode = if opts.read_only {
        "ro"
    } else if opts.initial_locked {
        "locked"
    } else {
        "rw"
    };

    let posture = engine.policy().posture;

    eprintln!(
        "S² Semantic Substrate Web Adapter v{}\n  listening : http://{bound}\n  adapter   : {} ({:?}, mode={mode}, posture={posture})\n  browser   : http://{bound}/   (Accept: text/html)\n  agents    : curl http://{bound}/ | /api/v1/s2?c=card | /api/describe | /api/this | /api/lan/cards | /api/watch/services",
        env!("CARGO_PKG_VERSION"),
        info.adapter_id,
        info.elevation,
    );

    let app = build_router_with_options(engine, opts);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

// ============================================================================
// Structured Error & Response Helpers
// ============================================================================

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
    kind: &'static str,
    hint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    required_ring: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    caller_ring: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    available_domains: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    available_entities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    watch_url: Option<String>,
}

impl ErrorBody {
    fn simple(kind: &'static str, error: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            kind,
            hint: hint.into(),
            namespace: None,
            verb: None,
            required_ring: None,
            caller_ring: None,
            available_domains: None,
            available_entities: None,
            watch_url: None,
        }
    }
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    body: Box<ErrorBody>,
}

impl ApiError {
    fn new(status: StatusCode, body: ErrorBody) -> Self {
        Self {
            status,
            body: Box::new(body),
        }
    }

    fn from_s2(err: S2Error) -> Self {
        match err {
            S2Error::Parse { message, hint } => {
                Self::new(StatusCode::BAD_REQUEST, ErrorBody::simple("parse", message, hint))
            }
            S2Error::Query {
                domain,
                message,
                hint,
            } => Self::new(
                StatusCode::BAD_REQUEST,
                ErrorBody::simple(
                    "query",
                    format!("query error on `{domain}`: {message}"),
                    hint,
                ),
            ),
            S2Error::UnknownDomain { requested } => {
                let mut body = ErrorBody::simple(
                    "unknown_domain",
                    format!("unknown domain `{requested}`"),
                    "Inspect GET /api/describe for all available domains and aliases.",
                );
                body.available_domains = Some(all_canonical_domain_names());
                Self::new(StatusCode::NOT_FOUND, body)
            }
            S2Error::NotFound { domain, id } => Self::new(
                StatusCode::NOT_FOUND,
                ErrorBody::simple(
                    "not_found",
                    format!("entity `{id}` not found in domain `{domain}`"),
                    format!(
                        "List entities via GET /api/this/{domain} or inspect schema via GET /api/describe/{domain}."
                    ),
                ),
            ),
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                siblings,
            } => Self::new(
                StatusCode::NOT_IMPLEMENTED,
                ErrorBody::simple(
                    "capability_unavailable",
                    format!("capability `{namespace}` is unavailable on `{host}`: {reason}"),
                    if siblings.is_empty() {
                        "List active capabilities via GET /api/this/capabilities.".into()
                    } else {
                        format!("Available sibling capabilities: {}", siblings.join(", "))
                    },
                ),
            ),
            S2Error::PolicyDenied(denial) => Self::new(
                StatusCode::FORBIDDEN,
                ErrorBody {
                    error: denial.message,
                    kind: "policy_denied",
                    hint: denial.hint,
                    namespace: Some(denial.namespace),
                    verb: Some(denial.verb),
                    required_ring: Some(denial.required_ring),
                    caller_ring: Some(denial.caller_ring),
                    available_domains: None,
                    available_entities: None,
                    watch_url: None,
                },
            ),
            S2Error::Adapter(msg) => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorBody::simple(
                    "adapter",
                    msg,
                    "Check host adapter availability or caller elevation via GET /api/this.",
                ),
            ),
        }
    }

    fn policy_denied(denial: PolicyDenial) -> Self {
        Self::from_s2(S2Error::PolicyDenied(Box::new(denial)))
    }

    fn bad_request(kind: &'static str, error: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ErrorBody::simple(kind, error, hint))
    }

    fn method_not_allowed(error: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            ErrorBody::simple("method_not_allowed", error, hint),
        )
    }

    fn watch_required(spec: &WatchSpec) -> Self {
        let url = build_watch_url(spec);
        let target_label = if let Some(ref pipeline) = spec.pipeline {
            pipeline.policy_targets().join(" + ")
        } else if let Some(ref sp) = spec.spectrum {
            sp.policy_namespace()
        } else if let Some(ref disp) = spec.display {
            disp.policy_namespace()
        } else if let Some(ref con) = spec.console {
            con.policy_namespace()
        } else if let Some(ref ns) = spec.namespace {
            ns.policy_namespace().to_owned()
        } else {
            spec.domain.name().to_owned()
        };
        let mut body = ErrorBody::simple(
            "watch_required",
            format!(
                "watch commands for `{target_label}` require a streaming Server-Sent Events (SSE) endpoint"
            ),
            format!("Open an SSE stream at GET {url}"),
        );
        body.watch_url = Some(url);
        Self::new(StatusCode::BAD_REQUEST, body)
    }

    fn read_only() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorBody::simple(
                "read_only",
                "mutations are disabled in read-only telemetry mode (use --dry-run to plan)",
                "Append --dry-run to preview the mutation plan without modifying host state, or restart without --read-only.",
            ),
        )
    }

    fn locked() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorBody::simple(
                "locked",
                "mutations are paused by the runtime safety lock (use --dry-run to preview)",
                "Unlock the safety lock from localhost (top-bar Lock chip or PUT /api/policy {\"locked\":false}), or append --dry-run to preview.",
            ),
        )
    }

    fn from_json_rejection(rej: JsonRejection, hint: impl Into<String>) -> Self {
        Self::bad_request("parse", rej.body_text(), hint)
    }
}

fn command_contains_mutation(cmd: &S2Command) -> bool {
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

fn force_dry_run(cmd: &mut S2Command) {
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

impl From<S2Error> for ApiError {
    fn from(value: S2Error) -> Self {
        Self::from_s2(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

fn all_canonical_domain_names() -> Vec<&'static str> {
    CanonicalDomain::ALL.iter().map(|d| d.name()).collect()
}

fn parse_domain_or_404(raw: &str) -> Result<CanonicalDomain, ApiError> {
    CanonicalDomain::parse(raw).ok_or_else(|| {
        ApiError::from_s2(S2Error::UnknownDomain {
            requested: raw.to_owned(),
        })
    })
}

fn endpoint_map() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        (
            "GET /api/v1/s2?c=<cmd>",
            "Unified thin S² read/query/dry-run/stream gateway (also accepts ?cmd=): executes any read-only S² command (JSON, binary wire, or raw image/blob via `as image/*` / Accept: image/*) and streams `watch ...` commands directly (SSE, MJPEG, fMP4, WAV, CBOR-Seq, Protobuf); rejects live mutations with 405 Method Not Allowed (CSRF-safe)",
        ),
        (
            "POST /api/v1/s2",
            "Unified thin S² command executor accepting JSON {\"c\": \"...\"} (or {\"cmd\": \"...\"}, optional \"dry_run\": bool, \"as\"/\"format\": \"...\") for local & fleet reads, queries, --dry-run plans, and live mutations (enforces 4-ring trust policy, runtime safety lock, and --read-only clamp)",
        ),
        (
            "GET /",
            "Content-negotiated root: JSON discovery manifest (default) or interactive dark-mode HTML Console (Accept: text/html)",
        ),
        (
            "GET /api",
            "Self-describing S² micro-manual and REST endpoint directory",
        ),
        (
            "GET /api/help",
            "Alias for GET /api — returns HelpGuide + REST endpoints",
        ),
        (
            "GET /api/describe",
            "Cold zero-I/O overview of all S² domains, aliases, capabilities, and elevation",
        ),
        (
            "GET /api/describe/codec",
            "Cold hot-codec manifest: registered LinqR entities, clauses, hot cache hit/miss stats, display encoders, media codecs, and active taps",
        ),
        (
            "GET /api/describe/proto/events",
            "Zero-protoc generated proto3 schema (text/x-protobuf; package s2.v1; message SystemEventRecord) for the unified system.events stream",
        ),
        (
            "GET /api/describe/proto/{entity}",
            "Zero-protoc generated syntax=\"proto3\" schema (text/x-protobuf; package s2.v1) for any registered S² entity",
        ),
        (
            "GET /api/describe/{domain}",
            "Cold typed schema, enum variants, verbs, examples, and JSON Schema for one domain",
        ),
        (
            "GET /api/ask?q=<intent>",
            "Cold natural-language intent resolver mapping goals to exact CLI and Web invocations",
        ),
        (
            "POST /api/ask",
            "Cold natural-language intent resolver accepting JSON {\"q\": \"...\"}",
        ),
        (
            "GET /api/this",
            "Single-turn host triage rollup (OS, CPU, DRAM, GPU VRAM, storage, services, sockets, anomalies)",
        ),
        (
            "GET /api/this/card",
            "Compact single-UDP MachineCard specification and health summary for this host",
        ),
        (
            "GET /api/this/doctor",
            "Compiled LinqR #[rules] anomaly & policy audit across all host domains",
        ),
        (
            "GET /api/this/setup",
            "Read-only OS-aware host setup, firewall, privilege, media/desktop, and daemon readiness checklist (optional ?category=network|privileges|media|daemon)",
        ),
        (
            "GET /api/this/capabilities",
            "List active Tier-0 system.* capability descriptors on this host (supports ?q=<shell-linq>)",
        ),
        (
            "GET /api/this/ns/console",
            "Read live text-mode virtual console screen buffer (aliases: tty, console/tty1; supports Accept: text/plain, text/x-ansi, image/png or ?mime=...&format=raw with Cache-Control: no-store; local-only by default)",
        ),
        (
            "GET /api/this/ns/display.monitors",
            "List connected display monitors (resolution, bounds, refresh_hz, scale, primary; supports ?q=<shell-linq>)",
        ),
        (
            "GET /api/this/ns/display.preview",
            "Capture compact 320px display preview (supports ?compression=auto|lossless|lossy|none, ?as=image/png|image/jpeg, Accept: image/png|image/jpeg|image/*, or ?format=raw; returns raw image with Cache-Control: no-store and X-S2-Encoder; default JSON; local-only by default)",
        ),
        (
            "GET /api/this/ns/display.capture?width=320&mode=rgb|gray",
            "Capture display image (aliases: screen.capture, screen.capture/<id>, display.capture/<id>, display.monitors/<id>.capture|preview) with optional width (32..=3840), mode (rgb|gray), compression=auto|lossless|lossy|none, and as=image/png|image/jpeg (Accept: image/png|image/jpeg or ?format=raw; local-only by default)",
        ),
        (
            "GET /api/this/ns/{path}",
            "Read a capability namespace (e.g. audio.volume, clock, display.monitors, screen.capture/mon-1, audio.devices.playback?q=...); Accept: <mime>, Accept: image/*, ?format=raw, or ?raw=1 streams raw blob bytes (`system.clipboard` and `system.display.capture|preview` payloads are secret-scoped to loopback by default; `system.clipboard.mime` metadata is always accessible)",
        ),
        (
            "PUT /api/this/ns/{path}",
            "Mutate a capability property via JSON {\"value\":...,\"args\":[...],\"dry_run\":bool} or raw MIME Content-Type (e.g. image/png, image/jpeg, text/plain) with ?dry_run=true; enforces --read-only",
        ),
        (
            "POST /api/this/ns/{path}",
            "Invoke a capability action (e.g. clock.sync, clipboard.clear) with optional JSON {\"args\":[...],\"dry_run\":bool} or ?dry_run=true; enforces --read-only",
        ),
        (
            "GET /api/this/{domain}",
            "Query domain via ?q=<shell-native-linq> OR individual ?where=&having=&orderby=&skip=&take=&select=&as=json|ndjson|cbor|cbor-seq|protobuf|proto (also honors Accept: application/cbor, application/cbor-seq, application/x-protobuf, application/x-ndjson, text/x-protobuf)",
        ),
        (
            "GET /api/this/{domain}/{key}",
            "O(1) point lookup for a single entity by canonical key",
        ),
        (
            "GET /api/lan",
            "Zero-TCP mDNS LAN fleet discovery (?q=<shell-linq> OR ?where=&orderby=&take=&select=&count=&exists=)",
        ),
        (
            "GET /api/lan/cards",
            "Alias for GET /api/lan — query discovered LAN peer MachineCards via Shell-Native LINQ",
        ),
        (
            "GET /api/lan/suitable",
            "Read-only workload suitability evaluator (?profile=inference|encoding|build&target=all|this|<host>&vram=&ram=&cores=&disk=&max_age=&split=&allow_unverified=)",
        ),
        (
            "GET /api/lan/wol",
            "List locally cached Wake-on-LAN host MAC entries (opportunistically seeds this host's own NICs)",
        ),
        (
            "GET /api/lan/{target}/tile",
            "Read-only Fleet Control Plane Wall tile for `this` or a discovered LAN peer (resolves pixel preview, text-mode console, or honest telemetry fallback; Cache-Control: no-store; enforces caller trust ring and zero-downgrade verified transport)",
        ),
        (
            "POST /api/lan/{target}/exec",
            "Gear-2 fleet fan-out executor accepting {\"cmd\": \"...\"} against a LAN peer or `all` (with capability pruning)",
        ),
        (
            "POST /api/lan/{target}/wake",
            "Send (or dry-run plan) a 102-byte UDP Wake-on-LAN magic packet for a cached hostname or MAC address via optional JSON {\"dry_run\": bool, \"broadcast\": \"...\"} (enforces system.power.wake run policy and read-only/locked clamp)",
        ),
        (
            "GET /api/koi",
            "Opportunistic horizontal Koi space summary (space name, verified & uninstrumented peers, local MeshHttps routes)",
        ),
        (
            "GET /api/policy",
            "Inspect active 4-ring capability trust policy, read-only clamp status, caller trust ring, and policy file path",
        ),
        (
            "PUT /api/policy",
            "Update capability trust policy posture or per-namespace overrides (strictly loopback Local callers only; persists to ~/.s2/policy.json)",
        ),
        (
            "GET /api/explain/{target}",
            "Full-stack horizontal (Koi) + vertical (S²) causal explanation for a service, route, or port",
        ),
        (
            "POST /api/exec",
            "Agnostic executor accepting {\"cmd\": \"...\"} (incl. then/also/--dry-run/as cbor|protobuf|proto) OR {\"domain\": \"...\", \"wire_query\": {...}}; honors `as` clause and Accept: binary wire negotiation",
        ),
        (
            "POST /api/query/{domain}",
            "Direct linqr-wire WireQuery JSON AST execution against a domain",
        ),
        (
            "GET /api/watch/audio?as=wav|aac|mp3",
            "Live continuous audio stream (RIFF WAV, ADTS AAC, or MP3; aliases: audio/playback, audio/mic, audio.devices/playback, audio.devices/recording; supports ?gain=&channels=&take=&within=; enforces Stream capability policy)",
        ),
        (
            "GET /api/watch/audio.spectrum",
            "Live FFT audio spectrum stream (?bins=3|8|16|24|32&layout=mono|stereo|quad|5.1|7.1|native&every=33ms&as=sse|cbor-seq|protobuf&q=...; honors Accept: binary negotiation; enforces Stream capability policy)",
        ),
        (
            "GET /api/watch/console",
            "Live incremental virtual console diff stream over SSE (event: console_diff; aliases: tty, console/tty1; supports ?every=&within=&take=&no_initial=; enforces Stream policy, local-only by default)",
        ),
        (
            "GET /api/watch/display.capture?width=640&every=30hz&as=mp4",
            "Live hardware/OS H.264 fragmented MP4 video stream (aliases: screen.capture, screen.capture/<id>, display.preview; optional &audio=playback|mic&gain= for muxed A/V video/mp4; enforces strictest-ring Stream capability policy)",
        ),
        (
            "GET /api/watch/display.capture?width=256&mode=rgb|gray&every=500ms&q=...",
            "Live display capture/preview stream with motion, changed_pct, luma, dominant_color, and encoder metadata (?compression=auto|lossless|lossy|none&as=sse|multipart/x-mixed-replace|cbor-seq|protobuf; zero-Base64 multipart/x-mixed-replace with X-S2-* headers; supports screen.capture/<id>, ?monitor=<id>, or display.monitors/<id>.capture|preview; enforces Stream capability policy)",
        ),
        (
            "GET /api/watch/pipeline?src=...&as=mp4",
            "Unified typed multi-track reactive media pipeline (?src=screen.capture+%2B+audio, ?src=file://./pic.png&as=mjpeg, or direct /api/watch/screen.capture+audio?as=mp4; supports video/mp4, audio/wav, audio/aac, audio/mpeg, multipart/x-mixed-replace; enforces strictest-ring Stream policy across all tracks)",
        ),
        (
            "GET /api/watch/system.events?q=where category=audio.device&as=sse|cbor-seq|protobuf",
            "Unified live OS event stream (alias /api/watch/events; also supports Tier-0 namespace watches: audio.devices, display.monitors, appearance, clipboard; supports SSE, CBOR-Seq, and delimited Protobuf v3; enforces Stream capability policy)",
        ),
        (
            "GET /api/watch/{domain}",
            "Live reactive watch stream: SSE (text/event-stream, default), CBOR-Seq (as=cbor-seq / Accept: application/cbor-seq), or delimited Protobuf v3 (as=protobuf / Accept: application/x-protobuf); supports ?q=&where=&select=&take=&within=&every=&changes_only=&no_initial=&as=; initial matching `snapshot` rows count toward `take` unless `changes_only=true` / `no_initial=true` is passed",
        ),
        (
            "POST /mcp",
            "Streamable HTTP JSON-RPC 2.0 MCP endpoint exposing the 2-tool surface (s2_discover, s2_exec; enforces --read-only)",
        ),
    ])
}

fn build_watch_url(spec: &WatchSpec) -> String {
    let mut parts = Vec::new();
    let base_target = if let Some(ref pipeline) = spec.pipeline {
        let src_parts: Vec<String> = pipeline
            .sources
            .iter()
            .map(|src| match src {
                PipelineSource::ScreenCapture { monitor_key, .. } => match monitor_key {
                    Some(id) => format!("screen.capture/{id}"),
                    None => "screen.capture".to_owned(),
                },
                PipelineSource::FileImage { path, .. } | PipelineSource::FileMedia { path, .. } => {
                    path.clone()
                }
                PipelineSource::Audio {
                    device_key,
                    direction,
                    ..
                } => match (device_key, direction) {
                    (Some(id), AudioDirection::Recording) => format!("audio/mic/{id}"),
                    (None, AudioDirection::Recording) => "audio/mic".to_owned(),
                    (Some(id), AudioDirection::Playback) => format!("audio/playback/{id}"),
                    (None, AudioDirection::Playback) => "audio".to_owned(),
                },
            })
            .collect();
        if !src_parts.is_empty() {
            parts.push(format!(
                "src={}",
                percent_encode_query_component(&src_parts.join(" + "))
            ));
        }
        "pipeline".to_owned()
    } else if let Some(ref sp) = spec.spectrum {
        parts.push(format!("bins={}", sp.options.bins));
        parts.push(format!("layout={}", sp.options.layout.as_str()));
        if spec.interval != s2_engine::default_spectrum_interval() {
            parts.push(format!("every={}ms", spec.interval.as_millis()));
        }
        match (&sp.device_key, sp.direction) {
            (Some(id), AudioDirection::Playback) => {
                format!("audio.devices.playback/{id}.spectrum")
            }
            (Some(id), AudioDirection::Recording) => {
                format!("audio.devices.recording/{id}.spectrum")
            }
            (None, AudioDirection::Recording) => "audio.devices.recording".into(),
            (None, AudioDirection::Playback) => "audio.spectrum".into(),
        }
    } else if let Some(ref disp) = spec.display {
        if let Some(w) = disp.options.width {
            parts.push(format!("width={w}"));
        }
        parts.push(format!("mode={}", disp.options.mode.as_str()));
        if disp.options.compression != DisplayCompression::Auto {
            parts.push(format!("compression={}", disp.options.compression.as_str()));
        }
        if spec.interval != s2_engine::default_display_watch_interval() {
            parts.push(format!("every={}ms", spec.interval.as_millis()));
        }
        match (&disp.monitor_key, disp.is_preview) {
            (Some(id), false) => format!("display.capture/{id}"),
            (Some(id), true) => format!("display.preview/{id}"),
            (None, false) => "display.capture".into(),
            (None, true) => "display.preview".into(),
        }
    } else if let Some(ref con) = spec.console {
        if spec.interval != s2_engine::default_console_watch_interval() {
            parts.push(format!("every={}ms", spec.interval.as_millis()));
        }
        match &con.vt_key {
            Some(id) => format!("console/{id}"),
            None => "console".into(),
        }
    } else if let Some(ref ns) = spec.namespace {
        let default_iv = if ns.canonical == "system.events" {
            s2_engine::default_system_events_interval()
        } else {
            s2_engine::default_watch_interval()
        };
        if spec.interval != default_iv {
            parts.push(format!("every={}ms", spec.interval.as_millis()));
        }
        ns.canonical.clone()
    } else {
        if let Some(ref key) = spec.point_key {
            parts.push(format!("key={}", percent_encode_query_component(key)));
        }
        if spec.interval != s2_engine::default_watch_interval() {
            parts.push(format!("every={}ms", spec.interval.as_millis()));
        }
        spec.domain.name().to_owned()
    };

    if let Some(take) = spec.take {
        parts.push(format!("take={take}"));
    }
    if let Some(within) = spec.within {
        parts.push(format!("within={}ms", within.as_millis()));
    }
    if spec.no_initial {
        parts.push("no_initial=true".into());
    }
    if let Some(fmt) = spec.output_format {
        parts.push(format!(
            "as={}",
            percent_encode_query_component(fmt.as_mime())
        ));
    }
    if parts.is_empty() {
        format!("/api/watch/{base_target}")
    } else {
        format!("/api/watch/{base_target}?{}", parts.join("&"))
    }
}

fn percent_encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Returns `true` only when the client explicitly negotiates `text/html` (e.g. a browser)
/// with non-zero quality and at least as high priority as `application/json`.
fn wants_html(accept_header: Option<&str>) -> bool {
    let Some(raw) = accept_header else {
        return false;
    };

    let mut html_q: Option<f32> = None;
    let mut json_q: Option<f32> = None;

    for part in raw.split(',') {
        let mut segments = part.split(';');
        let media = segments.next().unwrap_or("").trim().to_ascii_lowercase();
        let mut q = 1.0f32;
        for param in segments {
            let p = param.trim();
            if let Some(val) = p
                .strip_prefix("q=")
                .or_else(|| p.strip_prefix("Q="))
                && let Ok(parsed) = val.trim().parse::<f32>()
            {
                q = parsed;
            }
        }
        if media == "text/html" {
            html_q = Some(html_q.map_or(q, |cur| cur.max(q)));
        } else if media == "application/json" {
            json_q = Some(json_q.map_or(q, |cur| cur.max(q)));
        }
    }

    match (html_q, json_q) {
        (Some(hq), Some(jq)) => hq > 0.0 && hq >= jq,
        (Some(hq), None) => hq > 0.0,
        _ => false,
    }
}

async fn run_engine_blocking<F, T>(engine: Arc<S2Engine>, f: F) -> Result<T, ApiError>
where
    F: FnOnce(&S2Engine) -> Result<T, S2Error> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || f(engine.as_ref()))
        .await
        .map_err(|e| ApiError::from_s2(S2Error::Adapter(format!("worker task failed: {e}"))))?
        .map_err(ApiError::from_s2)
}

// ============================================================================
// Handlers
// ============================================================================

#[derive(Debug, Serialize)]
struct DiscoveryManifest {
    service: &'static str,
    version: &'static str,
    target: &'static str,
    mode: &'static str,
    read_only_clamp: bool,
    locked: bool,
    effective_read_only: bool,
    adapter: String,
    os_family: String,
    caller_user: String,
    elevation: String,
    capabilities: Vec<String>,
    linq_grammar: String,
    domains: Vec<&'static str>,
    endpoints: BTreeMap<&'static str, &'static str>,
    examples: Vec<&'static str>,
    next_step: &'static str,
}

async fn root_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    if wants_html(accept) {
        return Html(INDEX_HTML).into_response();
    }

    let info = state.engine.adapter_info();
    let guide = state.engine.help();
    let locked = state.is_locked();
    let effective_read_only = state.opts.read_only || locked;
    let manifest = DiscoveryManifest {
        service: "s2-semantic-substrate",
        version: env!("CARGO_PKG_VERSION"),
        target: "this",
        mode: if effective_read_only { "ro" } else { "rw" },
        read_only_clamp: state.opts.read_only,
        locked,
        effective_read_only,
        adapter: info.adapter_id,
        os_family: info.os_family,
        caller_user: info.caller_user,
        elevation: format!("{:?}", info.elevation),
        capabilities: info.capabilities,
        linq_grammar: guide.grammar,
        domains: all_canonical_domain_names(),
        endpoints: endpoint_map(),
        examples: vec![
            "GET /api/v1/s2?c=card",
            "GET /api/v1/s2?c=packages%20where%20name%20~%20open",
            "GET /api/v1/s2?c=watch%20update",
            "POST /api/v1/s2 {\"c\":\"fleet/all run update.run --dry-run\"}",
            "GET /api/this",
            "GET /api/this/card",
            "GET /api/this/doctor",
            "GET /api/this/setup",
            "GET /api/lan/cards?q=where%20dram_mb%20lt%208192",
            "GET /api/lan/suitable?profile=inference&vram=12GiB&ram=16GiB",
            "POST /api/lan/all/exec {\"cmd\":\"memory where medium=vram\"}",
            "GET /api/describe/services",
            "GET /api/ask?q=gpu+vram",
            "GET /api/this/services?q=where%20status=up%20take%2010",
            "GET /api/this/services/EventLog",
            "POST /api/exec {\"cmd\":\"devices where bus.bottlenecked\"}",
            "GET /api/watch/services?take=5&within=10s",
        ],
        next_step: "Inspect /api/help, /api/describe, or /api/ask?q=<intent> (cold, zero I/O); triage host via /api/this, /api/this/card, and /api/this/doctor; discover peers via /api/lan/cards; stream live deltas via /api/watch/{domain}.",
    };

    Json(manifest).into_response()
}

async fn styles_css_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLES_CSS)
}

async fn kit_css_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], KIT_CSS)
}

async fn settings_js_handler() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        SETTINGS_JS,
    )
}

async fn app_js_handler() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        APP_JS,
    )
}

async fn mascot_png_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png")], MASCOT_PNG)
}

#[derive(Debug, Serialize)]
struct ApiHelpResponse {
    #[serde(flatten)]
    help: S2Response,
    endpoints: BTreeMap<&'static str, &'static str>,
}

async fn help_handler(State(state): State<AppState>) -> impl IntoResponse {
    let resp = ApiHelpResponse {
        help: S2Response::Help(state.engine.help()),
        endpoints: endpoint_map(),
    };
    Json(resp)
}

async fn describe_overview_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.engine.describe_overview())
}

#[derive(Debug, Serialize)]
struct DescribeCodecResponse {
    descriptor: CodecDescriptor,
    stats: HotCodecStats,
    display_encoders: Vec<String>,
    media_codecs: Vec<String>,
    active_taps: ActiveTapSummary,
}

async fn describe_codec_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(DescribeCodecResponse {
        descriptor: state.engine.codec_descriptor(),
        stats: state.engine.codec_stats(),
        display_encoders: state.engine.adapter().display_encoders(),
        media_codecs: state.engine.media_codecs(),
        active_taps: state.engine.active_tap_summary(),
    })
}

async fn describe_proto_handler(
    State(state): State<AppState>,
    Path(raw_entity): Path<String>,
) -> Result<Response, ApiError> {
    let entity = raw_entity.trim().trim_start_matches('/');
    match state.engine.proto_schema(entity) {
        Ok(proto) => Ok((
            [(header::CONTENT_TYPE, "text/x-protobuf; charset=utf-8")],
            proto,
        )
            .into_response()),
        Err(_) => {
            let entities: Vec<String> = state
                .engine
                .codec_descriptor()
                .entities
                .into_iter()
                .map(|e| e.name)
                .collect();
            let hint = format!(
                "Registered entities: {}. Inspect GET /api/describe/codec for aliases and schemas.",
                entities.join(", ")
            );
            let mut body = ErrorBody::simple(
                "unknown_entity",
                format!("unknown proto3 entity `{entity}`"),
                hint,
            );
            body.available_entities = Some(entities);
            Err(ApiError::new(StatusCode::NOT_FOUND, body))
        }
    }
}

async fn describe_domain_handler(
    State(state): State<AppState>,
    Path(domain): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let canonical = parse_domain_or_404(&domain)?;
    Ok(Json(state.engine.describe_domain(canonical)))
}

#[derive(Debug, Default, Deserialize)]
struct AskQuery {
    #[serde(default)]
    q: String,
}

async fn ask_get_handler(
    State(state): State<AppState>,
    Query(params): Query<AskQuery>,
) -> impl IntoResponse {
    Json(state.engine.ask(&params.q))
}

async fn ask_post_handler(
    State(state): State<AppState>,
    payload: Result<Json<AskQuery>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(body) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send JSON body {\"q\": \"gpu vram\"} or use GET /api/ask?q=gpu+vram.",
        )
    })?;
    Ok(Json(state.engine.ask(&body.q)))
}

async fn this_handler(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let resp = run_engine_blocking(state.engine, |eng| eng.execute_str("this")).await?;
    Ok(Json(resp))
}

async fn card_handler(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let resp = run_engine_blocking(state.engine, |eng| eng.execute_str("card")).await?;
    Ok(Json(resp))
}

async fn doctor_handler(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let resp = run_engine_blocking(state.engine, |eng| eng.execute_str("doctor")).await?;
    Ok(Json(resp))
}

#[derive(Debug, Default, Deserialize)]
struct SetupQueryParams {
    category: Option<String>,
}

async fn setup_handler(
    State(state): State<AppState>,
    Query(params): Query<SetupQueryParams>,
) -> Result<impl IntoResponse, ApiError> {
    let category = match params
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(SetupCategory::parse_str(raw).ok_or_else(|| {
            ApiError::bad_request(
                "parse",
                format!("unknown setup category `{raw}`"),
                "Valid categories: network (network_fleet), privileges, media (media_desktop), daemon. Example: GET /api/this/setup?category=network",
            )
        })?),
        None => None,
    };

    let report = run_engine_blocking(state.engine, move |eng| eng.setup_check(category)).await?;
    Ok(Json(S2Response::Setup(report)))
}

async fn capabilities_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Query(params): Query<DomainQueryParams>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let read_only = state.is_effective_read_only();
    let linq = params.to_linq_string();
    let dq = parse_domain_query_str(CanonicalDomain::Capabilities, &linq)?;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let wire_fmt = resolve_domain_wire_format(params.r#as.as_deref(), dq.output_format, accept)?;
    if wire_fmt == Some(WireFormat::ProtoSchema) {
        return proto_schema_response(state.engine.as_ref(), "capabilities");
    }
    let details = dq.details || dq.point_key.is_some();
    let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        eng.execute_capabilities_for_caller(
            dq.wire_query,
            dq.point_key.as_deref(),
            details,
            caller_ring,
            read_only,
        )
    })
    .await?;
    encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
}

#[derive(Debug, Default, Deserialize)]
struct NamespaceGetParams {
    q: Option<String>,
    #[serde(rename = "where")]
    where_clause: Option<String>,
    having: Option<String>,
    orderby: Option<String>,
    skip: Option<usize>,
    take: Option<usize>,
    select: Option<String>,
    count: Option<bool>,
    exists: Option<bool>,
    details: Option<bool>,
    mime: Option<String>,
    format: Option<String>,
    raw: Option<String>,
    width: Option<String>,
    mode: Option<String>,
    compression: Option<String>,
    #[serde(rename = "as")]
    r#as: Option<String>,
}

impl NamespaceGetParams {
    fn to_linq_string(&self) -> String {
        let dqp = DomainQueryParams {
            q: self.q.clone(),
            where_clause: self.where_clause.clone(),
            having: self.having.clone(),
            orderby: self.orderby.clone(),
            skip: self.skip,
            take: self.take,
            select: self.select.clone(),
            count: self.count,
            exists: self.exists,
            details: self.details,
            r#as: None,
        };
        dqp.to_linq_string()
    }

    fn raw_override(&self) -> Option<bool> {
        if let Some(ref fmt) = self.format {
            let low = fmt.trim().to_ascii_lowercase();
            if matches!(
                low.as_str(),
                "raw" | "png" | "jpeg" | "jpg" | "image" | "binary" | "text" | "plain" | "ansi"
            ) {
                return Some(true);
            }
            if low == "json" {
                return Some(false);
            }
        }
        if self.raw.as_deref().is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        }) {
            return Some(true);
        }
        None
    }
}

#[derive(Debug, Default, Deserialize)]
struct NamespaceMutateParams {
    dry_run: Option<bool>,
}

fn parse_namespace_path_api(raw: &str) -> Result<NamespacePath, ApiError> {
    let cleaned = raw.trim().trim_start_matches('/');
    NamespacePath::parse(cleaned).map_err(|message| {
        ApiError::from_s2(S2Error::Parse {
            message,
            hint: "Use canonical `system.*` paths or Tier-0 monikers (audio, appearance, clock/time, clipboard/clip, display/displays/screen/screens).".into(),
        })
    })
}

/// Returns `Some(true)` for display preview targets, `Some(false)` for capture targets,
/// or `None` for non-capture namespaces.
fn display_capture_kind(path: &NamespacePath) -> Option<bool> {
    path.display_capture_target().map(|(_, is_preview)| is_preview)
}

fn parse_display_width_param(raw: &str) -> Result<u32, ApiError> {
    let parsed: u32 = raw.trim().parse().map_err(|_| {
        ApiError::from_s2(S2Error::Parse {
            message: format!("invalid display `width` value `{raw}`"),
            hint: "Specify an integer width between 32 and 3840 pixels (e.g. `?width=320`)."
                .into(),
        })
    })?;
    DisplayCaptureOptions::validate_width(parsed).map_err(|message| {
        ApiError::from_s2(S2Error::Parse {
            message,
            hint: "Specify an integer width between 32 and 3840 pixels (e.g. `?width=320`)."
                .into(),
        })
    })
}

fn parse_display_mode_param(raw: &str) -> Result<DisplayColorMode, ApiError> {
    DisplayColorMode::parse_str(raw).map_err(|message| {
        ApiError::from_s2(S2Error::Parse {
            message,
            hint: "Supported modes: rgb | gray (e.g. `?mode=rgb`, `?mode=gray`).".into(),
        })
    })
}

fn parse_display_compression_param(raw: &str) -> Result<DisplayCompression, ApiError> {
    DisplayCompression::parse_str(raw).map_err(|message| {
        ApiError::from_s2(S2Error::Parse {
            message,
            hint: "Supported compression tiers: auto | lossless | lossy | none (e.g. `?compression=auto`)."
                .into(),
        })
    })
}

fn extract_encoder_from_blob_preview(preview: &str) -> Option<&str> {
    let inner = preview.rsplit_once('(')?.1.strip_suffix(')')?;
    let last = inner.rsplit(',').next()?.trim();
    if last.contains('/') && !last.is_empty() {
        Some(last)
    } else {
        None
    }
}

fn parse_wire_format_param(raw: &str) -> Result<WireFormat, ApiError> {
    WireFormat::parse(raw).ok_or_else(|| {
        ApiError::bad_request(
            "parse",
            format!("unsupported wire output format `{raw}`"),
            "Supported wire formats: json, ndjson, cbor, cbor-seq, protobuf (pb), proto.",
        )
    })
}

fn resolve_domain_wire_format(
    query_as: Option<&str>,
    cmd_output_format: Option<S2OutputFormat>,
    accept_header: Option<&str>,
) -> Result<Option<WireFormat>, ApiError> {
    if let Some(raw_as) = query_as.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(parse_wire_format_param(raw_as)?));
    }
    if let Some(wf) = cmd_output_format.and_then(S2OutputFormat::as_wire_format) {
        return Ok(Some(wf));
    }
    Ok(accept_header.and_then(WireFormat::from_accept_header))
}

fn proto_schema_response(engine: &S2Engine, entity: &str) -> Result<Response, ApiError> {
    let proto = engine.proto_schema(entity)?;
    Ok((
        [(header::CONTENT_TYPE, "text/x-protobuf; charset=utf-8")],
        proto,
    )
        .into_response())
}

fn binary_wire_response(mime: &'static str, bytes: Vec<u8>) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    resp
}

fn encode_s2_response_wire(
    engine: &S2Engine,
    resp: S2Response,
    wire_fmt: Option<WireFormat>,
) -> Result<Response, ApiError> {
    match wire_fmt {
        None | Some(WireFormat::Json | WireFormat::Sse | WireFormat::MultipartMixedReplace) => {
            Ok(Json(resp).into_response())
        }
        Some(WireFormat::ProtoSchema) => match &resp {
            S2Response::QueryResult { domain, .. } => proto_schema_response(engine, domain),
            S2Response::Card(_) => proto_schema_response(engine, "lan"),
            _ => Err(ApiError::bad_request(
                "parse",
                "proto3 schema output requires a typed entity domain",
                "Fetch a schema directly via GET /api/describe/proto/{entity} (e.g. processes, services, metrics).",
            )),
        },
        Some(wf @ (WireFormat::Cbor | WireFormat::CborSeq | WireFormat::Protobuf | WireFormat::Ndjson)) => {
            match &resp {
                S2Response::QueryResult { domain, rows, .. } => {
                    let bytes = engine.encode_rows_for(domain, rows, wf)?;
                    Ok(binary_wire_response(wf.as_mime(), bytes))
                }
                S2Response::Card(card) if wf == WireFormat::Protobuf => {
                    let val = serde_json::to_value(card).map_err(|e| {
                        ApiError::from_s2(S2Error::Adapter(format!(
                            "failed to serialize MachineCard for protobuf: {e}"
                        )))
                    })?;
                    let bytes = engine.encode_rows_for("lan", &[val], wf)?;
                    Ok(binary_wire_response(wf.as_mime(), bytes))
                }
                _ if matches!(wf, WireFormat::Cbor | WireFormat::CborSeq) => {
                    let val = serde_json::to_value(&resp).map_err(|e| {
                        ApiError::from_s2(S2Error::Adapter(format!(
                            "failed to serialize response for CBOR: {e}"
                        )))
                    })?;
                    let bytes = cbor::encode_cbor_value(&val);
                    Ok(binary_wire_response(wf.as_mime(), bytes))
                }
                _ if wf == WireFormat::Ndjson => {
                    let mut bytes = serde_json::to_vec(&resp).map_err(|e| {
                        ApiError::from_s2(S2Error::Adapter(format!(
                            "failed to serialize response for NDJSON: {e}"
                        )))
                    })?;
                    bytes.push(b'\n');
                    Ok(binary_wire_response(wf.as_mime(), bytes))
                }
                _ => Err(ApiError::bad_request(
                    "parse",
                    "protobuf encoding requires a typed entity query result",
                    "Query a typed domain (e.g. GET /api/this/processes?as=protobuf) or use `as=cbor`.",
                )),
            }
        }
    }
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

fn parse_ip_header_token(raw: &str) -> Option<IpAddr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed
        .parse::<IpAddr>()
        .or_else(|_| trimmed.parse::<SocketAddr>().map(|sa| sa.ip()))
        .ok()
        .map(normalize_ip)
}

fn extract_forwarded_ip(headers: &HeaderMap) -> Option<IpAddr> {
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
        && let Some(first) = xff.split(',').next()
        && let Some(ip) = parse_ip_header_token(first)
    {
        return Some(ip);
    }
    if let Some(xri) = headers.get("x-real-ip").and_then(|v| v.to_str().ok())
        && let Some(ip) = parse_ip_header_token(xri)
    {
        return Some(ip);
    }
    None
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

fn effective_caller_ip(peer_ip: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
    let peer = peer_ip.map(normalize_ip);
    let peer_is_loopback = peer.is_none_or(|ip| ip.is_loopback());
    if peer_is_loopback
        && let Some(forwarded) = extract_forwarded_ip(headers)
    {
        return Some(forwarded);
    }
    peer
}

/// Optional peer socket address extractor compatible with both `into_make_service_with_connect_info`
/// and `tower::ServiceExt::oneshot` unit tests (where no `ConnectInfo` extension is present).
struct MaybeConnectInfo(Option<SocketAddr>);

impl<S> axum::extract::FromRequestParts<S> for MaybeConnectInfo
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        let addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| *addr);
        Ok(Self(addr))
    }
}

/// Classifies an incoming HTTP caller into one of the 4 S² capability trust rings (`Local`, `Mesh`, `Lan`).
///
/// - Loopback peers (or `None` in unit tests) with no forwarded non-loopback IP map to [`TrustRing::Local`].
/// - Only loopback (or `None` test) connections may honor `X-Forwarded-For` / `X-Real-IP` / `X-Forwarded-Proto`,
///   preventing untrusted direct LAN callers from spoofing proxy headers.
/// - When Koi is connected, callers whose effective IP matches a known Koi peer address or arrive via a
///   loopback-proxied Koi HTTPS route (`X-Forwarded-Proto: https` + `Host: *.{koi.suffix}`) map to [`TrustRing::Mesh`].
/// - Otherwise non-loopback callers map to [`TrustRing::Lan`].
fn classify_caller_ring(
    peer_ip: Option<IpAddr>,
    headers: &HeaderMap,
    koi: &KoiSpaceSummary,
) -> TrustRing {
    let peer = peer_ip.map(normalize_ip);
    let peer_is_loopback = peer.is_none_or(|ip| ip.is_loopback());
    let Some(effective_ip) = effective_caller_ip(peer_ip, headers) else {
        return TrustRing::Local;
    };

    if effective_ip.is_loopback() {
        return TrustRing::Local;
    }

    if koi.connected {
        let ip_str = effective_ip.to_string();
        let matches_koi_peer = koi
            .uninstrumented_machines
            .iter()
            .any(|p| p.address.trim() == ip_str)
            || koi.verified_machines.iter().any(|m| m.trim() == ip_str);

        let is_koi_https_proxy = peer_is_loopback
            && headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
            && extract_host_without_port(headers).is_some_and(|host| {
                let suffix = koi.suffix.trim().trim_start_matches('.').to_ascii_lowercase();
                let matches_suffix =
                    !suffix.is_empty() && (host == suffix || host.ends_with(&format!(".{suffix}")));
                let matches_route = koi
                    .local_routes
                    .iter()
                    .any(|r| !r.fqdn.is_empty() && r.fqdn.eq_ignore_ascii_case(&host));
                matches_suffix || matches_route
            });

        if matches_koi_peer || is_koi_https_proxy {
            return TrustRing::Mesh;
        }
    }

    TrustRing::Lan
}

async fn resolve_caller_ring(
    engine: &Arc<S2Engine>,
    connect_info: MaybeConnectInfo,
    headers: &HeaderMap,
) -> TrustRing {
    let peer_ip = connect_info.0.map(|addr| addr.ip());
    if effective_caller_ip(peer_ip, headers).is_none_or(|ip| ip.is_loopback()) {
        return TrustRing::Local;
    }
    let eng = Arc::clone(engine);
    let koi = tokio::task::spawn_blocking(move || eng.koi_space_summary())
        .await
        .unwrap_or_default();
    classify_caller_ring(peer_ip, headers, &koi)
}

fn watch_policy_target(spec: &WatchSpec) -> String {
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

fn check_pipeline_policy(
    engine: &S2Engine,
    pipeline: &PipelineSpec,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<(), S2Error> {
    for target in pipeline.policy_targets() {
        engine.check_policy(&target, PolicyVerb::Stream, caller_ring, read_only)?;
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

fn check_command_policy(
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
        _ => Ok(()),
    }
}

/// Inspects `Accept`, `?mime=`, `?format=`, and `?raw=` to determine the MIME hint to pass to
/// the adapter and whether a `NamespaceValue::Blob` should be streamed as raw binary bytes
/// instead of JSON.
fn negotiate_namespace_mime(
    accept_header: Option<&str>,
    query_mime: Option<&str>,
    raw_override: Option<bool>,
) -> (Option<String>, bool) {
    let explicit_query_mime = query_mime
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut json_q: Option<f32> = None;
    let mut best_raw: Option<(String, f32)> = None;

    if let Some(raw_accept) = accept_header {
        for part in raw_accept.split(',') {
            let mut segments = part.split(';');
            let media = segments.next().unwrap_or("").trim().to_ascii_lowercase();
            if media.is_empty() {
                continue;
            }
            let mut q = 1.0f32;
            for param in segments {
                let p = param.trim();
                if let Some(val) = p
                    .strip_prefix("q=")
                    .or_else(|| p.strip_prefix("Q="))
                    && let Ok(parsed) = val.trim().parse::<f32>()
                {
                    q = parsed;
                }
            }
            if q <= 0.0 {
                continue;
            }
            if media == "application/json" || media.ends_with("+json") {
                json_q = Some(json_q.map_or(q, |cur| cur.max(q)));
            } else if media == "image/*" || (media != "*/*" && !media.ends_with("/*")) {
                match &best_raw {
                    Some((cur_m, cur_q))
                        if *cur_q > q || (*cur_q == q && !cur_m.ends_with("/*")) => {}
                    _ => best_raw = Some((media, q)),
                }
            }
        }
    }

    let accept_wants_raw = match (&best_raw, json_q) {
        (Some((_, rq)), Some(jq)) => *rq > jq,
        (Some(_), None) => true,
        _ => false,
    };

    let wants_raw = raw_override.unwrap_or(accept_wants_raw);
    let accept_mime = if wants_raw && accept_wants_raw {
        best_raw.and_then(|(m, _)| {
            if m == "application/octet-stream" || m.ends_with("/*") {
                None
            } else {
                Some(m)
            }
        })
    } else {
        None
    };

    let mime_hint = explicit_query_mime.or(accept_mime);
    (mime_hint, wants_raw)
}

fn is_raw_blob_output_format(fmt: S2OutputFormat) -> bool {
    matches!(
        fmt,
        S2OutputFormat::TextPlain
            | S2OutputFormat::TextAnsi
            | S2OutputFormat::ImagePng
            | S2OutputFormat::ImageJpeg
            | S2OutputFormat::AudioWav
            | S2OutputFormat::AudioAac
            | S2OutputFormat::AudioMp3
            | S2OutputFormat::VideoMp4
    )
}

fn negotiate_v1_blob_accept(accept_header: Option<&str>) -> (Option<String>, bool) {
    let Some(raw_accept) = accept_header else {
        return (None, false);
    };

    let mut json_or_html_q: Option<f32> = None;
    let mut best_blob: Option<(String, f32)> = None;

    for part in raw_accept.split(',') {
        let mut segments = part.split(';');
        let media = segments.next().unwrap_or("").trim().to_ascii_lowercase();
        if media.is_empty() {
            continue;
        }
        let mut q = 1.0f32;
        for param in segments {
            let p = param.trim();
            if let Some(val) = p
                .strip_prefix("q=")
                .or_else(|| p.strip_prefix("Q="))
                && let Ok(parsed) = val.trim().parse::<f32>()
            {
                q = parsed;
            }
        }
        if q <= 0.0 {
            continue;
        }
        if media == "application/json" || media.ends_with("+json") || media == "text/html" {
            json_or_html_q = Some(json_or_html_q.map_or(q, |cur| cur.max(q)));
        } else if media == "image/*"
            || media.starts_with("image/")
            || media == "text/plain"
            || media == "text/x-ansi"
            || media == "application/octet-stream"
        {
            match &best_blob {
                Some((cur_m, cur_q))
                    if *cur_q > q || (*cur_q == q && !cur_m.ends_with("/*")) => {}
                _ => best_blob = Some((media, q)),
            }
        }
    }

    let wants_raw = match (&best_blob, json_or_html_q) {
        (Some((_, bq)), Some(jq)) => *bq > jq,
        (Some(_), None) => true,
        _ => false,
    };
    let mime_hint = if wants_raw {
        best_blob.and_then(|(m, _)| match m.as_str() {
            "image/png" | "image/jpeg" | "text/plain" | "text/x-ansi" => Some(m),
            _ => None,
        })
    } else {
        None
    };

    (mime_hint, wants_raw)
}

fn blob_raw_response(report: &s2_spec::NamespaceReadReport) -> Option<Response> {
    let NamespaceValue::Blob {
        mime,
        preview,
        raw_bytes,
        text,
        ..
    } = &report.value
    else {
        return None;
    };
    let payload = if !raw_bytes.is_empty() {
        raw_bytes.clone()
    } else if let Some(t) = text.as_deref() {
        t.as_bytes().to_vec()
    } else {
        Vec::new()
    };
    let mut http_resp = Response::new(Body::from(payload));
    if let Ok(ct) = header::HeaderValue::from_str(mime) {
        http_resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    if mime.starts_with("image/") || report.namespace.starts_with("system.console") {
        http_resp.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
    }
    if let Some(encoder) = extract_encoder_from_blob_preview(preview)
        && let Ok(val) = header::HeaderValue::from_str(encoder)
    {
        http_resp
            .headers_mut()
            .insert(header::HeaderName::from_static("x-s2-encoder"), val);
    }
    Some(http_resp)
}

fn json_scalar_to_arg(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

async fn namespace_get_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Path(raw_path): Path<String>,
    Query(params): Query<NamespaceGetParams>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let parsed_path = parse_namespace_path_api(&raw_path)?;
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    state.engine.check_policy(
        &parsed_path.canonical,
        PolicyVerb::Read,
        caller_ring,
        state.is_effective_read_only(),
    )?;

    let parsed_width = match params.width.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_w) => Some(parse_display_width_param(raw_w)?),
        None => None,
    };
    let parsed_mode = match params.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_m) => Some(parse_display_mode_param(raw_m)?),
        None => None,
    };
    let parsed_compression = match params
        .compression
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_c) => Some(parse_display_compression_param(raw_c)?),
        None => None,
    };
    let parsed_as = match params.r#as.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_as) => Some(S2OutputFormat::parse(raw_as)?),
        None => None,
    };

    let capture_opts = display_capture_kind(&parsed_path).map(|is_preview| {
        if is_preview {
            let defaults = DisplayCaptureOptions::preview();
            DisplayCaptureOptions {
                width: parsed_width.or(defaults.width),
                mode: parsed_mode.unwrap_or(defaults.mode),
                compression: parsed_compression.unwrap_or(defaults.compression),
            }
        } else {
            DisplayCaptureOptions {
                width: parsed_width,
                mode: parsed_mode.unwrap_or(DisplayColorMode::Rgb),
                compression: parsed_compression.unwrap_or(DisplayCompression::Auto),
            }
        }
    });

    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let raw_override = match parsed_as {
        Some(
            S2OutputFormat::TextPlain
            | S2OutputFormat::TextAnsi
            | S2OutputFormat::ImagePng
            | S2OutputFormat::ImageJpeg
            | S2OutputFormat::AudioWav
            | S2OutputFormat::AudioAac
            | S2OutputFormat::AudioMp3
            | S2OutputFormat::VideoMp4,
        ) => Some(true),
        Some(S2OutputFormat::Wire(_)) => Some(false),
        None => params.raw_override(),
    };
    let (negotiated_mime, wants_raw) =
        negotiate_namespace_mime(accept, params.mime.as_deref(), raw_override);

    let mime_hint = match parsed_as {
        Some(S2OutputFormat::TextPlain) => Some("text/plain".to_owned()),
        Some(S2OutputFormat::TextAnsi) => Some("text/x-ansi".to_owned()),
        Some(S2OutputFormat::ImageJpeg) => Some("image/jpeg".to_owned()),
        Some(S2OutputFormat::ImagePng) => Some("image/png".to_owned()),
        _ => negotiated_mime,
    };

    let output_format = if let Some(fmt) = parsed_as {
        Some(fmt)
    } else if wants_raw
        && mime_hint
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("text/plain"))
    {
        Some(S2OutputFormat::TextPlain)
    } else if wants_raw
        && mime_hint
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("text/x-ansi"))
    {
        Some(S2OutputFormat::TextAnsi)
    } else if wants_raw
        && mime_hint
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("image/jpeg"))
    {
        Some(S2OutputFormat::ImageJpeg)
    } else if wants_raw
        && mime_hint
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("image/png"))
    {
        Some(S2OutputFormat::ImagePng)
    } else if params.format.as_deref().is_some_and(|f| {
        matches!(f.trim().to_ascii_lowercase().as_str(), "jpeg" | "jpg")
    }) {
        Some(S2OutputFormat::ImageJpeg)
    } else {
        None
    };

    let linq = params.to_linq_string();
    let cmd = if !linq.is_empty() && capture_opts.is_none() {
        parse_command_str(&format!("get {} {linq}", parsed_path.canonical))?
    } else {
        S2Command::NamespaceGet {
            path: parsed_path,
            mime_hint,
            query: None,
            details: params.details.unwrap_or(false),
            capture_opts,
            output_format,
        }
    };

    let cmd_output_format = match &cmd {
        S2Command::NamespaceGet { output_format, .. } => *output_format,
        _ => output_format,
    };

    let resp =
        run_engine_blocking(Arc::clone(&state.engine), move |eng| eng.execute_command(cmd))
            .await?;

    if wants_raw
        && let S2Response::NamespaceRead(ref report) = resp
        && let Some(http_resp) = blob_raw_response(report)
    {
        return Ok(http_resp);
    }

    if matches!(resp, S2Response::QueryResult { .. }) {
        let wire_fmt = resolve_domain_wire_format(None, cmd_output_format, accept)?;
        return encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt);
    }

    Ok(Json(resp).into_response())
}

async fn namespace_put_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Path(raw_path): Path<String>,
    Query(query): Query<NamespaceMutateParams>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let parsed_path = parse_namespace_path_api(&raw_path)?;
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;

    let raw_ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    let ct_mime = raw_ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let is_json = ct_mime.is_empty() || ct_mime == "application/json" || ct_mime.ends_with("+json");

    if !is_json {
        let dry_run = query.dry_run.unwrap_or(false);
        if dry_run {
            state.engine.check_policy(
                &parsed_path.canonical,
                PolicyVerb::Read,
                caller_ring,
                state.is_effective_read_only(),
            )?;
        } else {
            check_mutation_policy(
                state.engine.as_ref(),
                &parsed_path.canonical,
                PolicyVerb::Write,
                caller_ring,
            )?;
            if state.is_effective_read_only() {
                return Err(state.mutation_blocked_error());
            }
        }
        let body_vec = body.to_vec();
        let resp = run_engine_blocking(state.engine, move |eng| {
            eng.execute_namespace_set_blob(&parsed_path, &[], &ct_mime, &body_vec, dry_run)
        })
        .await?;
        return Ok(Json(resp));
    }

    let val: Value = serde_json::from_slice(&body).map_err(|e| {
        ApiError::bad_request(
            "parse",
            format!("invalid JSON body for PUT /api/this/ns/{}: {e}", parsed_path.canonical),
            "Send JSON {\"value\": ..., \"args\": [...], \"dry_run\": false} or set a raw MIME Content-Type (e.g. image/png, text/plain).",
        )
    })?;
    let Some(obj) = val.as_object() else {
        return Err(ApiError::bad_request(
            "parse",
            "PUT /api/this/ns/{path} expects a JSON object when Content-Type is application/json",
            "Example: {\"value\": 0.5} or {\"value\": \"wallpaper.jpg\", \"fit\": \"cover\"}.",
        ));
    };

    let dry_run = query.dry_run.unwrap_or(false)
        || obj
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    if dry_run {
        state.engine.check_policy(
            &parsed_path.canonical,
            PolicyVerb::Read,
            caller_ring,
            state.is_effective_read_only(),
        )?;
    } else {
        state.engine.check_policy(
            &parsed_path.canonical,
            PolicyVerb::Write,
            caller_ring,
            false,
        )?;
        if state.is_effective_read_only() {
            return Err(state.mutation_blocked_error());
        }
    }

    let mut args: Vec<String> = Vec::new();
    if let Some(v) = obj.get("value")
        && let Some(s) = json_scalar_to_arg(v)
    {
        args.push(s);
    }
    if let Some(fit) = obj
        .get("fit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push(fit.to_owned());
    }
    if let Some(extra) = obj.get("args") {
        let Some(arr) = extra.as_array() else {
            return Err(ApiError::bad_request(
                "parse",
                "`args` field must be a JSON array",
                "Example: {\"args\": [\"0.5\"], \"dry_run\": true}.",
            ));
        };
        for item in arr {
            if let Some(s) = json_scalar_to_arg(item) {
                args.push(s);
            }
        }
    }

    if args.is_empty() {
        return Err(ApiError::bad_request(
            "parse",
            format!(
                "missing `value` or `args` for PUT /api/this/ns/{}",
                parsed_path.canonical
            ),
            "Send JSON {\"value\": ...} or {\"args\": [...]}.",
        ));
    }

    let resp = run_engine_blocking(state.engine, move |eng| {
        eng.execute_command(S2Command::NamespaceSet {
            path: parsed_path,
            args,
            dry_run,
        })
    })
    .await?;
    Ok(Json(resp))
}

async fn namespace_post_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Path(raw_path): Path<String>,
    Query(query): Query<NamespaceMutateParams>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let parsed_path = parse_namespace_path_api(&raw_path)?;
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;

    let mut args: Vec<String> = Vec::new();
    let mut body_dry_run = false;

    if !body.is_empty() && !body.iter().all(u8::is_ascii_whitespace) {
        let val: Value = serde_json::from_slice(&body).map_err(|e| {
            ApiError::bad_request(
                "parse",
                format!(
                    "invalid JSON body for POST /api/this/ns/{}: {e}",
                    parsed_path.canonical
                ),
                "Send optional JSON {\"args\": [...], \"dry_run\": true} or an empty body.",
            )
        })?;
        let Some(obj) = val.as_object() else {
            return Err(ApiError::bad_request(
                "parse",
                "POST /api/this/ns/{path} expects a JSON object or empty body",
                "Example: {\"args\": [\"ntp.service.org\"], \"dry_run\": true}.",
            ));
        };
        body_dry_run = obj
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(extra) = obj.get("args") {
            let Some(arr) = extra.as_array() else {
                return Err(ApiError::bad_request(
                    "parse",
                    "`args` field must be a JSON array",
                    "Example: {\"args\": [\"ntp.service.org\"]}.",
                ));
            };
            for item in arr {
                if let Some(s) = json_scalar_to_arg(item) {
                    args.push(s);
                }
            }
        }
    }

    let dry_run = query.dry_run.unwrap_or(false) || body_dry_run;
    if dry_run {
        state.engine.check_policy(
            &parsed_path.canonical,
            PolicyVerb::Read,
            caller_ring,
            state.is_effective_read_only(),
        )?;
    } else {
        check_mutation_policy(
            state.engine.as_ref(),
            &parsed_path.canonical,
            PolicyVerb::Run,
            caller_ring,
        )?;
        if state.is_effective_read_only() {
            return Err(state.mutation_blocked_error());
        }
    }

    let resp = run_engine_blocking(state.engine, move |eng| {
        eng.execute_command(S2Command::NamespaceRun {
            path: parsed_path,
            args,
            dry_run,
        })
    })
    .await?;
    Ok(Json(resp))
}

#[derive(Debug, Default, Deserialize)]
struct DomainQueryParams {
    q: Option<String>,
    #[serde(rename = "where")]
    where_clause: Option<String>,
    having: Option<String>,
    orderby: Option<String>,
    skip: Option<usize>,
    take: Option<usize>,
    select: Option<String>,
    count: Option<bool>,
    exists: Option<bool>,
    details: Option<bool>,
    #[serde(rename = "as")]
    r#as: Option<String>,
}

impl DomainQueryParams {
    fn to_linq_string(&self) -> String {
        if let Some(ref q) = self.q {
            let trimmed = q.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }

        let mut parts: Vec<String> = Vec::new();
        if self.details == Some(true) {
            parts.push("details".into());
        }
        if let Some(ref h) = self.having
            && !h.trim().is_empty()
        {
            parts.push(format!("having {}", h.trim()));
        }
        if let Some(ref w) = self.where_clause
            && !w.trim().is_empty()
        {
            parts.push(format!("where {}", w.trim()));
        }
        if let Some(ref o) = self.orderby
            && !o.trim().is_empty()
        {
            parts.push(format!("orderby {}", o.trim()));
        }
        if let Some(skip) = self.skip {
            parts.push(format!("skip {skip}"));
        }
        if let Some(take) = self.take {
            parts.push(format!("take {take}"));
        }
        if let Some(ref sel) = self.select
            && !sel.trim().is_empty()
        {
            parts.push(format!("select {}", sel.trim()));
        }
        if self.count == Some(true) {
            parts.push("count".into());
        } else if self.exists == Some(true) {
            parts.push("exists".into());
        }

        parts.join(" ")
    }
}

async fn domain_query_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Path(domain): Path<String>,
    Query(params): Query<DomainQueryParams>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let canonical = parse_domain_or_404(&domain)?;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());

    match canonical {
        CanonicalDomain::This => {
            let wire_fmt = resolve_domain_wire_format(params.r#as.as_deref(), None, accept)?;
            let resp = run_engine_blocking(Arc::clone(&state.engine), |eng| {
                eng.execute_command(S2Command::HostRollup)
            })
            .await?;
            encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
        }
        CanonicalDomain::Card => {
            let wire_fmt = resolve_domain_wire_format(params.r#as.as_deref(), None, accept)?;
            if wire_fmt == Some(WireFormat::ProtoSchema) {
                return proto_schema_response(state.engine.as_ref(), "lan");
            }
            let resp = run_engine_blocking(Arc::clone(&state.engine), |eng| {
                eng.execute_command(S2Command::Card)
            })
            .await?;
            encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
        }
        CanonicalDomain::Doctor => {
            let wire_fmt = resolve_domain_wire_format(params.r#as.as_deref(), None, accept)?;
            let resp = run_engine_blocking(Arc::clone(&state.engine), |eng| {
                eng.execute_command(S2Command::Doctor)
            })
            .await?;
            encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
        }
        CanonicalDomain::Capabilities => {
            let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
            let read_only = state.is_effective_read_only();
            let linq = params.to_linq_string();
            let dq = parse_domain_query_str(CanonicalDomain::Capabilities, &linq)?;
            let wire_fmt =
                resolve_domain_wire_format(params.r#as.as_deref(), dq.output_format, accept)?;
            if wire_fmt == Some(WireFormat::ProtoSchema) {
                return proto_schema_response(state.engine.as_ref(), "capabilities");
            }
            let details = dq.details || dq.point_key.is_some();
            let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
                eng.execute_capabilities_for_caller(
                    dq.wire_query,
                    dq.point_key.as_deref(),
                    details,
                    caller_ring,
                    read_only,
                )
            })
            .await?;
            encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
        }
        other => {
            let linq = params.to_linq_string();
            let dq = parse_domain_query_str(other, &linq)?;
            let wire_fmt =
                resolve_domain_wire_format(params.r#as.as_deref(), dq.output_format, accept)?;
            if wire_fmt == Some(WireFormat::ProtoSchema) {
                return proto_schema_response(state.engine.as_ref(), other.name());
            }
            let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
                eng.execute_command(S2Command::Query(dq))
            })
            .await?;
            encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
        }
    }
}

async fn domain_point_lookup_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Path((domain, key)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let canonical = parse_domain_or_404(&domain)?;
    if matches!(
        canonical,
        CanonicalDomain::This | CanonicalDomain::Card | CanonicalDomain::Doctor
    ) {
        return Err(ApiError::from_s2(S2Error::Query {
            domain: canonical.name().to_owned(),
            message: format!(
                "domain `{}` does not support entity point lookups",
                canonical.name()
            ),
            hint: format!("Query GET /api/this/{} directly.", canonical.name()),
        }));
    }

    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let wire_fmt = resolve_domain_wire_format(None, None, accept)?;
    if wire_fmt == Some(WireFormat::ProtoSchema) {
        return proto_schema_response(state.engine.as_ref(), canonical.name());
    }
    let resp = if canonical == CanonicalDomain::Capabilities {
        let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
        let read_only = state.is_effective_read_only();
        run_engine_blocking(Arc::clone(&state.engine), move |eng| {
            eng.execute_capabilities_for_caller(
                WireQuery::default(),
                Some(&key),
                true,
                caller_ring,
                read_only,
            )
        })
        .await?
    } else {
        run_engine_blocking(Arc::clone(&state.engine), move |eng| {
            eng.execute_wire_query(canonical, WireQuery::default(), Some(&key))
        })
        .await?
    };
    encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
}

async fn lan_query_handler(
    State(state): State<AppState>,
    Query(params): Query<DomainQueryParams>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let linq = params.to_linq_string();
    let dq = parse_domain_query_str(CanonicalDomain::Lan, &linq)?;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let wire_fmt = resolve_domain_wire_format(params.r#as.as_deref(), dq.output_format, accept)?;
    if wire_fmt == Some(WireFormat::ProtoSchema) {
        return proto_schema_response(state.engine.as_ref(), "lan");
    }
    let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        eng.execute_command(S2Command::Query(dq))
    })
    .await?;
    encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
}

#[derive(Debug, Default, Deserialize)]
struct LanSuitableParams {
    profile: Option<String>,
    target: Option<String>,
    vram: Option<String>,
    ram: Option<String>,
    cores: Option<String>,
    disk: Option<String>,
    max_age: Option<String>,
    split: Option<String>,
    allow_unverified: Option<String>,
}

async fn lan_suitable_handler(
    State(state): State<AppState>,
    Query(params): Query<LanSuitableParams>,
) -> Result<impl IntoResponse, ApiError> {
    let raw_profile = params
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("inference");
    let profile = WorkloadProfile::parse_str(raw_profile).ok_or_else(|| {
        ApiError::bad_request(
            "parse",
            format!("unknown workload profile `{raw_profile}`"),
            "Supported profiles: `inference`, `encoding`, `build`. Example: GET /api/lan/suitable?profile=inference&vram=12GiB&ram=16GiB",
        )
    })?;

    let target = params
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all")
        .to_owned();

    let mut spec = WorkloadSpec::for_profile(profile);

    if let Some(raw_vram) = params.vram.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mb = parse_capacity_mb(raw_vram).map_err(|msg| {
            ApiError::bad_request(
                "parse",
                format!("invalid `vram` capacity `{raw_vram}`: {msg}"),
                "Use capacities like `vram=12GiB`, `vram=8GB`, or `vram=4096MiB`.",
            )
        })?;
        spec.min_vram_mb = Some(mb);
    }

    if let Some(raw_ram) = params.ram.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mb = parse_capacity_mb(raw_ram).map_err(|msg| {
            ApiError::bad_request(
                "parse",
                format!("invalid `ram` capacity `{raw_ram}`: {msg}"),
                "Use capacities like `ram=16GiB`, `ram=32GB`, or `ram=8192MiB`.",
            )
        })?;
        spec.min_ram_mb = Some(mb);
    }

    if let Some(raw_cores) = params.cores.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let cores: u64 = raw_cores.parse().map_err(|_| {
            ApiError::bad_request(
                "parse",
                format!("invalid `cores` count `{raw_cores}`"),
                "Specify a non-negative integer CPU core count (e.g. `cores=8`).",
            )
        })?;
        spec.min_cpu_cores = Some(cores);
    }

    if let Some(raw_disk) = params.disk.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mb = parse_capacity_mb(raw_disk).map_err(|msg| {
            ApiError::bad_request(
                "parse",
                format!("invalid `disk` capacity `{raw_disk}`: {msg}"),
                "Use capacities like `disk=20GiB`, `disk=100GB`, or `disk=10240MiB`.",
            )
        })?;
        spec.min_disk_mb = Some(mb);
    }

    if let Some(raw_age) = params
        .max_age
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.max_evidence_age_secs = parse_workload_max_age_secs(raw_age)?;
    }

    if let Some(raw_split) = params
        .split
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.allow_multi_gpu_split = parse_workload_bool("split", raw_split)?;
    }

    if let Some(raw_unverified) = params
        .allow_unverified
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.require_verified = !parse_workload_bool("allow_unverified", raw_unverified)?;
    }

    let report =
        run_engine_blocking(state.engine, move |eng| eng.recommend_workload(&target, spec)).await?;
    Ok(Json(S2Response::WorkloadRecommendation(report)))
}

#[derive(Debug, Serialize)]
struct WolCacheResponse {
    kind: &'static str,
    entries: Vec<s2_spec::WolCacheEntry>,
}

fn seed_local_wol_cache_if_missing(eng: &S2Engine) {
    if let Ok(facts) = eng.adapter().host_facts()
        && eng.wol_cache().lookup_hostname(&facts.hostname).is_none()
        && let Ok(status) = eng.adapter().power_status()
    {
        eng.wol_cache().record_host_nics(
            &facts.hostname,
            Some(&facts.os_family),
            &status.wol_nics,
        );
    }
}

fn extract_wol_nics_from_namespace_read(
    report: &s2_spec::NamespaceReadReport,
) -> Option<Vec<s2_spec::WolNicInfo>> {
    let ns = report.namespace.as_str();
    if ns != "system.power" && ns != "system.power.wol" {
        return None;
    }
    let NamespaceValue::Subtree { entries } = &report.value else {
        return None;
    };
    let raw = entries.get("wol_nics").or_else(|| entries.get("nics"))?;
    let nics: Vec<s2_spec::WolNicInfo> = serde_json::from_value(raw.clone()).ok()?;
    if nics.is_empty() { None } else { Some(nics) }
}

fn harvest_wol_nics_from_response(engine: &S2Engine, host_hint: &str, resp: &S2Response) {
    match resp {
        S2Response::FleetResult { results, .. } => {
            for item in results {
                harvest_wol_nics_from_response(engine, &item.host, &item.response);
            }
        }
        S2Response::NamespaceRead(report) => {
            let host = host_hint.trim();
            if !host.is_empty()
                && !host.eq_ignore_ascii_case("all")
                && !host.eq_ignore_ascii_case("this")
                && let Some(nics) = extract_wol_nics_from_namespace_read(report)
            {
                engine.wol_cache().record_host_nics(host, None, &nics);
            }
        }
        S2Response::Batch { results, .. } => {
            for inner in results {
                harvest_wol_nics_from_response(engine, host_hint, inner);
            }
        }
        _ => {}
    }
}

async fn lan_wol_handler(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let entries = run_engine_blocking(state.engine, |eng| {
        seed_local_wol_cache_if_missing(eng);
        Ok(eng.wol_cache().list())
    })
    .await?;
    Ok(Json(WolCacheResponse {
        kind: "wol_cache",
        entries,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct LanWakePayload {
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    broadcast: Option<String>,
}

async fn lan_wake_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Path(target): Path<String>,
    Query(query): Query<NamespaceMutateParams>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let target_trimmed = target.trim().to_owned();
    if target_trimmed.is_empty() {
        return Err(ApiError::bad_request(
            "parse",
            "empty Wake-on-LAN target",
            "Specify a cached hostname or MAC address in POST /api/lan/{target}/wake.",
        ));
    }

    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let payload: LanWakePayload = if body.is_empty() || body.iter().all(u8::is_ascii_whitespace) {
        LanWakePayload::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            ApiError::bad_request(
                "parse",
                format!("invalid JSON body for POST /api/lan/{target_trimmed}/wake: {e}"),
                "Send optional JSON {\"dry_run\": true, \"broadcast\": \"192.168.1.255\"} or an empty body.",
            )
        })?
    };

    let dry_run = query.dry_run.unwrap_or(false) || payload.dry_run;
    if dry_run {
        state.engine.check_policy(
            "system.power.wake",
            PolicyVerb::Read,
            caller_ring,
            state.is_effective_read_only(),
        )?;
    } else {
        check_mutation_policy(
            state.engine.as_ref(),
            "system.power.wake",
            PolicyVerb::Run,
            caller_ring,
        )?;
        if state.is_effective_read_only() {
            return Err(state.mutation_blocked_error());
        }
    }

    let mut args = vec![target_trimmed.clone()];
    if let Some(bcast) = payload
        .broadcast
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push(format!("broadcast={bcast}"));
    }

    let resp = run_engine_blocking(state.engine, move |eng| {
        if eng.wol_cache().lookup_hostname(&target_trimmed).is_none() {
            seed_local_wol_cache_if_missing(eng);
        }
        eng.execute_power_wake(&args, dry_run)
            .map(S2Response::NamespaceReceipt)
    })
    .await?;
    Ok(Json(resp))
}

#[derive(Debug, Deserialize)]
struct LanExecPayload {
    cmd: String,
}

async fn lan_exec_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    Path(target): Path<String>,
    payload: Result<Json<LanExecPayload>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let Json(body) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send JSON body {\"cmd\": \"doctor\"} or {\"cmd\": \"memory where medium=vram\"}.",
        )
    })?;

    let full_cmd = if body.cmd.trim().is_empty() {
        format!("lan/{target}")
    } else {
        format!("lan/{target} {}", body.cmd.trim())
    };
    let parsed = parse_command_str(&full_cmd)?;
    let effective_read_only = state.is_effective_read_only();
    check_command_policy(
        state.engine.as_ref(),
        &parsed,
        caller_ring,
        effective_read_only,
    )?;
    if effective_read_only && command_contains_mutation(&parsed) {
        return Err(state.mutation_blocked_error());
    }

    let target_for_wol = target.clone();
    let resp = run_engine_blocking(state.engine, move |eng| {
        let resp = eng.execute_str(&full_cmd)?;
        harvest_wol_nics_from_response(eng, &target_for_wol, &resp);
        Ok(resp)
    })
    .await?;
    if let S2Response::WatchRequired(spec) = resp {
        return Err(ApiError::watch_required(&spec));
    }
    Ok(Json(resp))
}

#[derive(Debug, Serialize)]
struct FleetWallTile {
    host: String,
    kind: &'static str, // "pixel" | "console" | "telemetry"
    trust: String,
    health: String,
    coverage: String,
    os: String,
    distro: String,
    cpu_cores: u64,
    dram_mb: u64,
    vram_mb: u64,
    anomalies: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_data_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    console: Option<s2_spec::ConsoleScreen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback_reason: Option<String>,
}

fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base_tile_from_card(card: &s2_spec::MachineCard) -> FleetWallTile {
    FleetWallTile {
        host: card.id.clone(),
        kind: "telemetry",
        trust: card.trust.as_str().to_owned(),
        health: card.health.as_str().to_owned(),
        coverage: card.coverage.as_str().to_owned(),
        os: card.os.clone(),
        distro: card.distro.clone(),
        cpu_cores: card.cpu_cores,
        dram_mb: card.dram_mb,
        vram_mb: card.vram_mb,
        anomalies: card.anomalies,
        image_data_url: None,
        image_url: None,
        image_mime: None,
        console: None,
        fallback_reason: None,
    }
}

fn truncate_tile_reason(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn concise_tile_error(err: &S2Error) -> String {
    match err {
        S2Error::PolicyDenied(denial) => {
            if denial.required_ring.eq_ignore_ascii_case("local") {
                "policy_denied (local-only)".to_owned()
            } else {
                format!("policy_denied (requires {})", denial.required_ring)
            }
        }
        S2Error::CapabilityUnavailable { reason, .. } => {
            let low = reason.to_ascii_lowercase();
            if low.contains("permission") || low.contains("tty") || low.contains("vcs") {
                "permission_denied (tty group needed)".to_owned()
            } else if low.contains("headless")
                || low.contains("no display")
                || low.contains("no active display")
                || low.contains("no monitor")
            {
                "headless".to_owned()
            } else {
                truncate_tile_reason(reason, 96)
            }
        }
        S2Error::Adapter(msg) => {
            let low = msg.to_ascii_lowercase();
            if low.contains("policy_denied")
                || low.contains("403")
                || low.contains("local-only")
                || low.contains("not permitted")
            {
                "policy_denied (local-only)".to_owned()
            } else if low.contains("permission") || low.contains("tty") || low.contains("vcs") {
                "permission_denied (tty group needed)".to_owned()
            } else if low.contains("headless")
                || low.contains("no display")
                || low.contains("no monitor")
            {
                "headless".to_owned()
            } else if low.contains("timeout")
                || low.contains("timed out")
                || low.contains("unreachable")
                || low.contains("connect")
                || low.contains("tls")
                || low.contains("certificate")
                || low.contains("transport")
            {
                format!("transport_error ({})", truncate_tile_reason(msg, 72))
            } else {
                truncate_tile_reason(msg, 96)
            }
        }
        S2Error::NotFound { domain, id } => format!("not_found ({domain}/{id})"),
        other => truncate_tile_reason(&other.to_string(), 96),
    }
}

async fn lan_tile_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let target_trimmed = target.trim().to_owned();
    if target_trimmed.is_empty() {
        return Err(ApiError::bad_request(
            "parse",
            "empty Fleet Wall tile target",
            "Specify `this` or a discovered LAN peer id (e.g. GET /api/lan/this/tile).",
        ));
    }

    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let read_only = state.is_effective_read_only();

    let tile = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        let local_card = match eng.execute_command(S2Command::Card)? {
            S2Response::Card(card) => card,
            _ => {
                return Err(S2Error::Adapter(
                    "unexpected response while assembling local MachineCard".into(),
                ));
            }
        };

        let is_local = target_trimmed.eq_ignore_ascii_case("this")
            || target_trimmed.eq_ignore_ascii_case(&local_card.id);

        if is_local {
            let mut tile = base_tile_from_card(&local_card);
            let mut policy_denied_reason: Option<String> = None;
            let mut last_error_reason: Option<String> = None;

            // 1. Graphical Pixel Preview (enforces system.display.preview policy)
            match eng.check_policy(
                "system.display.preview",
                PolicyVerb::Read,
                caller_ring,
                read_only,
            ) {
                Ok(()) => {
                    if let Ok(preview_path) = NamespacePath::parse("display.preview") {
                        let cmd = S2Command::NamespaceGet {
                            path: preview_path,
                            mime_hint: Some("image/jpeg".to_owned()),
                            query: None,
                            details: false,
                            capture_opts: Some(DisplayCaptureOptions::preview()),
                            output_format: Some(S2OutputFormat::ImageJpeg),
                        };
                        match eng.execute_command(cmd) {
                            Ok(S2Response::NamespaceRead(report)) => {
                                if let NamespaceValue::Blob {
                                    raw_bytes, mime, ..
                                } = report.value
                                    && !raw_bytes.is_empty()
                                {
                                    let b64 = encode_base64_std(&raw_bytes);
                                    tile.kind = "pixel";
                                    tile.image_data_url = Some(format!("data:{mime};base64,{b64}"));
                                    tile.image_mime = Some(mime);
                                    return Ok(tile);
                                }
                            }
                            Err(err) => {
                                last_error_reason = Some(concise_tile_error(&err));
                            }
                            _ => {}
                        }
                    }
                }
                Err(S2Error::PolicyDenied(_)) => {
                    policy_denied_reason = Some("policy_denied (local-only)".to_owned());
                }
                Err(err) => {
                    last_error_reason = Some(concise_tile_error(&err));
                }
            }

            // 2. Text-Mode Console (enforces system.console policy)
            match eng.check_policy("system.console", PolicyVerb::Read, caller_ring, read_only) {
                Ok(()) => match eng.adapter().namespace_console_screen(None) {
                    Ok(screen) => {
                        tile.kind = "console";
                        tile.console = Some(screen);
                        return Ok(tile);
                    }
                    Err(err) => {
                        let reason = concise_tile_error(&err);
                        if last_error_reason.is_none()
                            || reason.starts_with("permission_denied")
                        {
                            last_error_reason = Some(reason);
                        }
                    }
                },
                Err(S2Error::PolicyDenied(_)) => {
                    if policy_denied_reason.is_none() {
                        policy_denied_reason = Some("policy_denied (local-only)".to_owned());
                    }
                }
                Err(err) => {
                    if last_error_reason.is_none() {
                        last_error_reason = Some(concise_tile_error(&err));
                    }
                }
            }

            // 3. Honest Telemetry Fallback
            tile.kind = "telemetry";
            tile.fallback_reason = policy_denied_reason
                .or(last_error_reason)
                .or_else(|| Some("headless / no active display".to_owned()));
            return Ok(tile);
        }

        // Remote discovered LAN peer (uses eng.fleet() verified transport, zero downgrade)
        let peers = eng.fleet().discover_cards()?;
        let peer = peers
            .into_iter()
            .find(|p| p.id.eq_ignore_ascii_case(&target_trimmed))
            .ok_or_else(|| S2Error::NotFound {
                domain: "lan".to_owned(),
                id: target_trimmed.clone(),
            })?;

        let mut tile = base_tile_from_card(&peer);

        // Untrusted ambient LAN callers may NOT proxy visual/console captures from remote peers
        if caller_ring == TrustRing::Lan {
            tile.kind = "telemetry";
            tile.fallback_reason = Some(
                "policy_denied (local or mesh caller required for Fleet Wall visuals)".to_owned(),
            );
            return Ok(tile);
        }

        let mut remote_err: Option<String> = None;

        // Step 1: Verified Koi mesh HTTPS peer with active graphical monitors -> direct browser HTTPS preview URL
        let https_base = peer.https_url.trim().trim_end_matches('/');
        if peer.trust == s2_spec::CardTrust::Verified && !https_base.is_empty() {
            match eng.fleet().remote_exec(&peer, "display.monitors") {
                Ok(S2Response::QueryResult { rows, .. }) if !rows.is_empty() => {
                    tile.kind = "pixel";
                    tile.image_url =
                        Some(format!("{https_base}/api/this/ns/display.preview?format=raw"));
                    return Ok(tile);
                }
                Ok(_) => {}
                Err(err) => {
                    remote_err = Some(concise_tile_error(&err));
                }
            }
        }

        // Step 2: Text-mode console via fleet remote_exec (JSON ConsoleScreen over verified HTTPS when verified)
        match eng.fleet().remote_exec(&peer, "console") {
            Ok(S2Response::NamespaceRead(report)) => {
                if let NamespaceValue::ConsoleScreen(screen) = report.value {
                    tile.kind = "console";
                    tile.console = Some(screen);
                    return Ok(tile);
                }
            }
            Ok(_) => {}
            Err(err) => {
                let reason = concise_tile_error(&err);
                if remote_err.is_none()
                    || reason.starts_with("policy_denied")
                    || reason.starts_with("permission_denied")
                {
                    remote_err = Some(reason);
                }
            }
        }

        // Step 3: Honest Telemetry Fallback
        tile.kind = "telemetry";
        tile.fallback_reason = remote_err.or_else(|| {
            if peer.trust != s2_spec::CardTrust::Verified {
                Some("ambient peer (verify via Koi mesh for live visual previews)".to_owned())
            } else {
                Some("headless / no active display".to_owned())
            }
        });
        Ok(tile)
    })
    .await?;

    Ok(([(header::CACHE_CONTROL, "no-store")], Json(tile)))
}

async fn koi_handler(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let summary = run_engine_blocking(state.engine, |eng| Ok(eng.koi_space_summary())).await?;
    Ok(Json(summary))
}

#[derive(Debug, Serialize)]
struct PolicyResponse {
    policy: CapabilityPolicy,
    read_only_clamp: bool,
    locked: bool,
    effective_read_only: bool,
    caller_ring: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
}

fn policy_path_string() -> Option<String> {
    CapabilityPolicy::default_policy_path().map(|p| p.to_string_lossy().into_owned())
}

fn persist_policy_best_effort(policy: &CapabilityPolicy) -> Option<String> {
    #[cfg(test)]
    {
        let _ = policy;
        None
    }
    #[cfg(not(test))]
    {
        if std::env::var_os("S2_NO_PERSIST_POLICY").is_some() {
            return None;
        }
        policy.save_default().err()
    }
}

fn apply_policy_verb_field(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    verb: PolicyVerb,
    rule: &mut NamespaceRule,
) -> Result<(), ApiError> {
    let Some(val) = obj.get(field) else {
        return Ok(());
    };
    match val {
        Value::Null => {
            rule.set_verb(verb, None);
            Ok(())
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("default")
                || trimmed.eq_ignore_ascii_case("inherit")
                || trimmed.eq_ignore_ascii_case("reset")
            {
                rule.set_verb(verb, None);
                return Ok(());
            }
            let ring = TrustRing::parse_str(trimmed).ok_or_else(|| {
                ApiError::bad_request(
                    "parse",
                    format!("invalid trust ring `{trimmed}` for `{field}`"),
                    "Supported trust rings: `off`, `local`, `mesh`, `lan`, or `default` (to clear override).",
                )
            })?;
            rule.set_verb(verb, Some(ring));
            Ok(())
        }
        _ => Err(ApiError::bad_request(
            "parse",
            format!("`{field}` must be a string trust ring or null"),
            "Supported trust rings: `off`, `local`, `mesh`, `lan`, or `default`.",
        )),
    }
}

async fn policy_get_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let locked = state.is_locked();
    Ok(Json(PolicyResponse {
        policy: state.engine.policy(),
        read_only_clamp: state.opts.read_only,
        locked,
        effective_read_only: state.opts.read_only || locked,
        caller_ring: caller_ring.as_str(),
        policy_path: policy_path_string(),
        warning: None,
    }))
}

async fn policy_put_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    if caller_ring != TrustRing::Local {
        return Err(ApiError::policy_denied(PolicyDenial {
            namespace: "system.policy".into(),
            verb: PolicyVerb::Write.as_str().into(),
            required_ring: TrustRing::Local.as_str().into(),
            caller_ring: caller_ring.as_str().into(),
            message: format!(
                "caller in `{}` ring is not permitted to modify host capability policy (local loopback only)",
                caller_ring.as_str()
            ),
            hint: "Modify capability policy from localhost/127.0.0.1 (local console or CLI)."
                .into(),
        }));
    }

    let Json(val) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send JSON {\"posture\": \"trusted_mesh\"}, {\"namespace\": \"system.audio.spectrum\", \"stream\": \"lan\"}, or {\"policy\": {...}}.",
        )
    })?;
    let Some(obj) = val.as_object() else {
        return Err(ApiError::bad_request(
            "parse",
            "PUT /api/policy expects a JSON object",
            "Send {\"posture\": ...}, {\"namespace\": ..., \"stream\": ...}, or {\"policy\": {...}}.",
        ));
    };

    let mut next = state.engine.policy();
    let mut touched = false;
    let mut policy_changed = false;
    let mut want_locked_opt: Option<bool> = None;

    if let Some(locked_val) = obj.get("locked") {
        let Some(want_locked) = locked_val.as_bool() else {
            return Err(ApiError::bad_request(
                "parse",
                "`locked` must be a boolean",
                "Example: {\"locked\": true} or {\"locked\": false}.",
            ));
        };
        if state.opts.read_only && !want_locked {
            return Err(ApiError::read_only());
        }
        want_locked_opt = Some(want_locked);
        touched = true;
    }

    if let Some(full_policy_val) = obj.get("policy") {
        let parsed: CapabilityPolicy =
            serde_json::from_value(full_policy_val.clone()).map_err(|e| {
                ApiError::bad_request(
                    "parse",
                    format!("invalid `policy` payload: {e}"),
                    "Inspect the expected schema via GET /api/policy.",
                )
            })?;
        next = parsed;
        touched = true;
        policy_changed = true;
    }

    if let Some(posture_val) = obj.get("posture") {
        let Some(posture_str) = posture_val.as_str() else {
            return Err(ApiError::bad_request(
                "parse",
                "`posture` must be a string",
                "Supported postures: `local_only`, `trusted_mesh`, `trusted_mesh_ops`, `open_lan_read`.",
            ));
        };
        let posture = PolicyPosture::parse_str(posture_str).ok_or_else(|| {
            ApiError::bad_request(
                "parse",
                format!("unknown policy posture `{posture_str}`"),
                "Supported postures: `local_only`, `trusted_mesh`, `trusted_mesh_ops`, `open_lan_read`.",
            )
        })?;
        let preset = CapabilityPolicy::for_posture(posture);
        next.posture = preset.posture;
        next.defaults = preset.defaults;
        if obj
            .get("reset_overrides")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            next.overrides = preset.overrides;
        }
        touched = true;
        policy_changed = true;
    }

    if let Some(defaults_val) = obj.get("defaults") {
        let Some(defaults_obj) = defaults_val.as_object() else {
            return Err(ApiError::bad_request(
                "parse",
                "`defaults` must be a JSON object",
                "Example: {\"defaults\": {\"read\": \"mesh\", \"stream\": \"mesh\"}}.",
            ));
        };
        apply_policy_verb_field(defaults_obj, "read", PolicyVerb::Read, &mut next.defaults)?;
        apply_policy_verb_field(
            defaults_obj,
            "stream",
            PolicyVerb::Stream,
            &mut next.defaults,
        )?;
        apply_policy_verb_field(defaults_obj, "write", PolicyVerb::Write, &mut next.defaults)?;
        apply_policy_verb_field(defaults_obj, "run", PolicyVerb::Run, &mut next.defaults)?;
        touched = true;
        policy_changed = true;
    }

    if let Some(ns_val) = obj.get("namespace") {
        let Some(raw_ns) = ns_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(ApiError::bad_request(
                "parse",
                "`namespace` must be a non-empty string",
                "Example: {\"namespace\": \"system.audio.spectrum\", \"stream\": \"lan\"}.",
            ));
        };
        let canonical_ns = NamespacePath::parse(raw_ns)
            .map(|p| p.canonical)
            .unwrap_or_else(|_| raw_ns.to_ascii_lowercase());
        let mut rule = next
            .overrides
            .get(&canonical_ns)
            .cloned()
            .unwrap_or_default();
        apply_policy_verb_field(obj, "read", PolicyVerb::Read, &mut rule)?;
        apply_policy_verb_field(obj, "stream", PolicyVerb::Stream, &mut rule)?;
        apply_policy_verb_field(obj, "write", PolicyVerb::Write, &mut rule)?;
        apply_policy_verb_field(obj, "run", PolicyVerb::Run, &mut rule)?;
        if rule == NamespaceRule::default() {
            next.overrides.remove(&canonical_ns);
        } else {
            next.overrides.insert(canonical_ns, rule);
        }
        touched = true;
        policy_changed = true;
    }

    if !touched {
        return Err(ApiError::bad_request(
            "parse",
            "PUT /api/policy requires at least one of `locked`, `posture`, `namespace`, `defaults`, or `policy`",
            "Example: {\"locked\": true}, {\"posture\": \"trusted_mesh\"}, or {\"namespace\": \"system.audio.spectrum\", \"stream\": \"lan\"}.",
        ));
    }

    if let Some(want_locked) = want_locked_opt {
        state.locked.store(want_locked, Ordering::Release);
    }

    let warning = if policy_changed {
        state.engine.set_policy(next.clone());
        persist_policy_best_effort(&next)
    } else {
        None
    };

    let locked = state.is_locked();
    Ok(Json(PolicyResponse {
        policy: next,
        read_only_clamp: state.opts.read_only,
        locked,
        effective_read_only: state.opts.read_only || locked,
        caller_ring: caller_ring.as_str(),
        policy_path: policy_path_string(),
        warning,
    }))
}

async fn explain_handler(
    State(state): State<AppState>,
    Path(target): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let resp = run_engine_blocking(state.engine, move |eng| {
        eng.execute_command(S2Command::Explain(target))
    })
    .await?;
    Ok(Json(resp))
}

#[derive(Debug, Deserialize)]
struct WireExecPayload {
    #[serde(default = "s2_spec::default_wire_query_version")]
    version: u32,
    domain: String,
    #[serde(default)]
    point_key: Option<String>,
    #[serde(default)]
    wire_query: WireQuery,
    #[serde(default)]
    details: bool,
}

fn execute_command_for_caller(
    eng: &S2Engine,
    parsed: S2Command,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<S2Response, S2Error> {
    match parsed {
        S2Command::DescribeNamespace(path) => {
            Ok(S2Response::DescribeNamespace(
                eng.describe_namespace_for_caller(&path, caller_ring, read_only)?,
            ))
        }
        S2Command::Query(dq) if dq.domain == CanonicalDomain::Capabilities => {
            let details = dq.details || dq.point_key.is_some();
            eng.execute_capabilities_for_caller(
                dq.wire_query,
                dq.point_key.as_deref(),
                details,
                caller_ring,
                read_only,
            )
        }
        other => eng.execute_command(other),
    }
}

#[derive(Debug, Default, Deserialize)]
struct S2V1QueryParams {
    c: Option<String>,
    cmd: Option<String>,
    #[serde(rename = "as")]
    r#as: Option<String>,
    format: Option<String>,
}

async fn execute_parsed_command_response(
    state: &AppState,
    mut parsed: S2Command,
    caller_ring: TrustRing,
    explicit_as: Option<&str>,
    accept: Option<&str>,
    allow_watch_stream: bool,
    allow_raw_blob: bool,
) -> Result<Response, ApiError> {
    let explicit_trimmed = explicit_as.map(str::trim).filter(|s| !s.is_empty());

    if allow_watch_stream && let S2Command::Watch(mut spec) = parsed {
        if spec.output_format.is_none()
            && let Some(raw_fmt) = explicit_trimmed
        {
            spec.output_format = Some(S2OutputFormat::parse(raw_fmt)?);
        }
        return dispatch_watch_spec_response(state, spec, caller_ring, accept).await;
    }

    let read_only = state.is_effective_read_only();
    check_command_policy(state.engine.as_ref(), &parsed, caller_ring, read_only)?;
    if read_only && command_contains_mutation(&parsed) {
        return Err(state.mutation_blocked_error());
    }

    let mut explicit_wire_str: Option<&str> = None;
    let mut explicit_raw_blob = false;
    let mut explicit_raw_format: Option<S2OutputFormat> = None;

    if let Some(raw_fmt) = explicit_trimmed {
        if allow_raw_blob && raw_fmt.eq_ignore_ascii_case("raw") {
            explicit_raw_blob = true;
        } else if allow_raw_blob
            && let Ok(parsed_fmt) = S2OutputFormat::parse(raw_fmt)
            && is_raw_blob_output_format(parsed_fmt)
        {
            explicit_raw_blob = true;
            explicit_raw_format = Some(parsed_fmt);
        } else {
            explicit_wire_str = Some(raw_fmt);
        }
    }

    let (accept_blob_mime, accept_wants_blob) = if allow_raw_blob {
        negotiate_v1_blob_accept(accept)
    } else {
        (None, false)
    };

    if allow_raw_blob
        && let S2Command::NamespaceGet {
            ref mut mime_hint,
            ref mut output_format,
            ..
        } = parsed
    {
        if let Some(fmt) = explicit_raw_format {
            if output_format.is_none() {
                *output_format = Some(fmt);
            }
            if mime_hint.is_none() {
                *mime_hint = Some(fmt.as_mime().to_owned());
            }
        } else if let Some(fmt) = (*output_format).filter(|f| is_raw_blob_output_format(*f)) {
            if mime_hint.is_none() {
                *mime_hint = Some(fmt.as_mime().to_owned());
            }
        } else if accept_wants_blob
            && output_format.is_none()
            && let Some(ref m) = accept_blob_mime
        {
            if mime_hint.is_none() {
                *mime_hint = Some(m.clone());
            }
            if let Ok(fmt) = S2OutputFormat::parse(m) {
                *output_format = Some(fmt);
            }
        }
    }

    let cmd_output_format = match &parsed {
        S2Command::Query(dq) => dq.output_format,
        S2Command::NamespaceGet { output_format, .. } => *output_format,
        _ => None,
    };

    let wire_fmt = resolve_domain_wire_format(explicit_wire_str, cmd_output_format, accept)?;
    if wire_fmt == Some(WireFormat::ProtoSchema)
        && let S2Command::Query(ref dq) = parsed
    {
        return proto_schema_response(state.engine.as_ref(), dq.domain.name());
    }

    let wants_raw_blob = allow_raw_blob
        && wire_fmt.is_none()
        && (explicit_raw_blob
            || cmd_output_format.is_some_and(is_raw_blob_output_format)
            || accept_wants_blob);

    let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        let resp = execute_command_for_caller(eng, parsed, caller_ring, read_only)?;
        harvest_wol_nics_from_response(eng, "", &resp);
        Ok(resp)
    })
    .await?;

    if let S2Response::WatchRequired(spec) = resp {
        return Err(ApiError::watch_required(&spec));
    }

    if wants_raw_blob
        && let S2Response::NamespaceRead(ref report) = resp
        && let Some(http_resp) = blob_raw_response(report)
    {
        return Ok(http_resp);
    }

    encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
}

async fn s2_v1_get_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Query(params): Query<S2V1QueryParams>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let raw_cmd = params
        .c
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            params
                .cmd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let Some(cmd_str) = raw_cmd else {
        return Err(ApiError::bad_request(
            "parse",
            "missing `c` query parameter for GET /api/v1/s2",
            "Pass an S² command in `?c=<command>`, e.g. GET /api/v1/s2?c=card or GET /api/v1/s2?c=watch%20update.",
        ));
    };

    let parsed = parse_command_str(cmd_str)?;

    // Strict CSRF safety: HTTP GET must never execute live state mutations.
    if command_contains_mutation(&parsed) {
        return Err(ApiError::method_not_allowed(
            "live mutations are not allowed via GET /api/v1/s2",
            "GET /api/v1/s2 only executes reads, queries, --dry-run plans, and watch streams. Use POST /api/v1/s2 with JSON body {\"c\": \"...\"} for live mutations.",
        ));
    }

    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let explicit_as = params.r#as.as_deref().or(params.format.as_deref());

    execute_parsed_command_response(&state, parsed, caller_ring, explicit_as, accept, true, true)
        .await
}

async fn s2_v1_post_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let Json(val) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send JSON body {\"c\": \"run update.run --dry-run\"} or {\"c\": \"fleet/all packages.updates\"}.",
        )
    })?;

    let Some(obj) = val.as_object() else {
        return Err(ApiError::bad_request(
            "parse",
            "POST /api/v1/s2 expects a JSON object",
            "Send JSON body {\"c\": \"...\"} (or {\"cmd\": \"...\"}, optional \"dry_run\": bool, \"format\": \"...\").",
        ));
    };

    let cmd_val = obj.get("c").or_else(|| obj.get("cmd"));
    let Some(cmd_str) = cmd_val.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ApiError::bad_request(
            "parse",
            "missing or empty `c` command string in POST /api/v1/s2 body",
            "Example: {\"c\": \"run update.run --dry-run\"} or {\"c\": \"fleet/all packages.updates\"}.",
        ));
    };

    let dry_run = match obj.get("dry_run") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(ApiError::bad_request(
                "parse",
                "`dry_run` field must be a boolean",
                "Example: {\"c\": \"run update.run\", \"dry_run\": true}.",
            ));
        }
    };

    let explicit_as = obj
        .get("as")
        .or_else(|| obj.get("format"))
        .and_then(Value::as_str);

    let mut parsed = parse_command_str(cmd_str)?;
    if dry_run {
        force_dry_run(&mut parsed);
    }

    execute_parsed_command_response(&state, parsed, caller_ring, explicit_as, accept, false, true)
        .await
}

async fn exec_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let read_only = state.is_effective_read_only();
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let Json(val) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send {\"cmd\": \"services where status=up take 5\"} OR {\"domain\": \"services\", \"wire_query\": {...}}.",
        )
    })?;

    let Some(obj) = val.as_object() else {
        return Err(ApiError::bad_request(
            "parse",
            "POST /api/exec expects a JSON object",
            "Send {\"cmd\": \"...\"} or {\"domain\": \"...\", \"wire_query\": {...}}.",
        ));
    };

    let explicit_as = obj.get("as").and_then(Value::as_str);

    if let Some(cmd_val) = obj.get("cmd") {
        let Some(cmd_str) = cmd_val.as_str() else {
            return Err(ApiError::bad_request(
                "parse",
                "`cmd` field must be a string",
                "Example: {\"cmd\": \"services where status=up take 5\"}.",
            ));
        };
        let parsed = parse_command_str(cmd_str)?;
        return execute_parsed_command_response(
            &state,
            parsed,
            caller_ring,
            explicit_as,
            accept,
            false,
            false,
        )
        .await;
    }

    if obj.contains_key("domain") {
        let wire_fmt = resolve_domain_wire_format(explicit_as, None, accept)?;
        let wire_req: WireExecPayload = serde_json::from_value(val).map_err(|e| {
            ApiError::bad_request(
                "parse",
                format!("invalid wire query payload: {e}"),
                "Expected {\"version\": 1, \"domain\": \"services\", \"point_key\": null, \"wire_query\": {...}}.",
            )
        })?;
        if wire_req.version != s2_spec::WIRE_QUERY_PROTOCOL_VERSION {
            return Err(ApiError::new(
                StatusCode::UPGRADE_REQUIRED,
                ErrorBody::simple(
                    "unsupported_version",
                    format!(
                        "unsupported wire query protocol version {}; supported version is {}",
                        wire_req.version,
                        s2_spec::WIRE_QUERY_PROTOCOL_VERSION
                    ),
                    format!(
                        "Send `version`: {} in structured POST /api/exec wire_query requests.",
                        s2_spec::WIRE_QUERY_PROTOCOL_VERSION
                    ),
                ),
            ));
        }
        let canonical = parse_domain_or_404(&wire_req.domain)?;
        if wire_fmt == Some(WireFormat::ProtoSchema) {
            return proto_schema_response(state.engine.as_ref(), canonical.name());
        }
        let details = wire_req.details || wire_req.point_key.is_some();
        let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
            if canonical == CanonicalDomain::Capabilities {
                eng.execute_capabilities_for_caller(
                    wire_req.wire_query,
                    wire_req.point_key.as_deref(),
                    details,
                    caller_ring,
                    read_only,
                )
            } else {
                eng.execute_wire_query_with_details(
                    canonical,
                    wire_req.wire_query,
                    wire_req.point_key.as_deref(),
                    details,
                )
            }
        })
        .await?;
        return encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt);
    }

    Err(ApiError::bad_request(
        "parse",
        "missing `cmd` or `domain` field in POST /api/exec body",
        "Send {\"cmd\": \"services where status=up\"} OR {\"domain\": \"devices\", \"wire_query\": {...}}.",
    ))
}

async fn wire_query_handler(
    State(state): State<AppState>,
    Path(domain): Path<String>,
    headers: HeaderMap,
    payload: Result<Json<WireQuery>, JsonRejection>,
) -> Result<Response, ApiError> {
    let canonical = parse_domain_or_404(&domain)?;
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let wire_fmt = resolve_domain_wire_format(None, None, accept)?;
    let Json(wire_query) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send a valid linqr-wire WireQuery JSON object (e.g. {\"take\": 10}).",
        )
    })?;
    if wire_fmt == Some(WireFormat::ProtoSchema) {
        return proto_schema_response(state.engine.as_ref(), canonical.name());
    }
    let resp = run_engine_blocking(Arc::clone(&state.engine), move |eng| {
        eng.execute_wire_query(canonical, wire_query, None)
    })
    .await?;
    encode_s2_response_wire(state.engine.as_ref(), resp, wire_fmt)
}

#[derive(Debug, Default, Deserialize)]
struct WatchQueryParams {
    q: Option<String>,
    src: Option<String>,
    audio: Option<String>,
    video: Option<String>,
    #[serde(rename = "loop")]
    loop_media: Option<String>,
    hw: Option<String>,
    bitrate: Option<String>,
    gain: Option<f32>,
    channels: Option<String>,
    key: Option<String>,
    #[serde(rename = "where")]
    where_clause: Option<String>,
    select: Option<String>,
    take: Option<usize>,
    within: Option<String>,
    every: Option<String>,
    no_initial: Option<bool>,
    changes_only: Option<bool>,
    bins: Option<u8>,
    layout: Option<String>,
    width: Option<String>,
    mode: Option<String>,
    compression: Option<String>,
    monitor: Option<String>,
    #[serde(rename = "as")]
    r#as: Option<String>,
}

impl WatchQueryParams {
    fn base_watch_query(&self) -> String {
        if let Some(ref q) = self.q {
            let trimmed = q.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(ref k) = self.key
            && !k.trim().is_empty()
        {
            parts.push(k.trim().to_owned());
        }
        if let Some(ref w) = self.where_clause
            && !w.trim().is_empty()
        {
            parts.push(format!("where {}", w.trim()));
        }
        if let Some(ref s) = self.select
            && !s.trim().is_empty()
        {
            parts.push(format!("select {}", s.trim()));
        }
        parts.join(" ")
    }

    fn pipeline_extra_query(&self, include_q: bool) -> Result<String, ApiError> {
        let mut parts: Vec<String> = Vec::new();
        if include_q
            && let Some(ref q) = self.q
            && !q.trim().is_empty()
        {
            parts.push(q.trim().to_owned());
        } else if let Some(ref w) = self.where_clause
            && !w.trim().is_empty()
        {
            parts.push(format!("where {}", w.trim()));
        }
        if let Some(ref raw_w) = self.width
            && !raw_w.trim().is_empty()
        {
            parts.push(format!("width={}", raw_w.trim()));
        }
        if let Some(ref raw_m) = self.mode
            && !raw_m.trim().is_empty()
        {
            parts.push(format!("mode={}", raw_m.trim()));
        }
        if let Some(ref raw_e) = self.every
            && !raw_e.trim().is_empty()
        {
            parts.push(format!("every {}", raw_e.trim()));
        }
        if let Some(ref raw_a) = self.audio
            && let Some(enabled) = parse_audio_toggle_only(raw_a)
        {
            parts.push(format!("audio={}", if enabled { "on" } else { "off" }));
        }
        if let Some(ref raw_v) = self.video
            && !raw_v.trim().is_empty()
        {
            let enabled = parse_on_off_param("video", raw_v)?;
            parts.push(format!("video={}", if enabled { "on" } else { "off" }));
        }
        if let Some(ref raw_l) = self.loop_media
            && !raw_l.trim().is_empty()
        {
            let enabled = parse_bool_param("loop", raw_l)?;
            parts.push(format!("loop={enabled}"));
        }
        if let Some(ref raw_hw) = self.hw
            && !raw_hw.trim().is_empty()
        {
            let hw = parse_hw_accel_param(raw_hw)?;
            parts.push(format!("hw={}", hw.as_str()));
        }
        if let Some(ref raw_br) = self.bitrate
            && !raw_br.trim().is_empty()
        {
            let kbps = parse_bitrate_param(raw_br)?;
            parts.push(format!("bitrate={kbps}"));
        }
        if let Some(g) = self.gain {
            let valid = validate_gain_param(g)?;
            parts.push(format!("gain={valid}"));
        }
        if let Some(raw_ch) = self
            .channels
            .as_deref()
            .or(self.layout.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("channels={raw_ch}"));
        }
        if let Some(take) = self.take {
            parts.push(format!("take {take}"));
        }
        if let Some(ref within) = self.within
            && !within.trim().is_empty()
        {
            parts.push(format!("within {}", within.trim()));
        }
        if let Some(ref raw_as) = self.r#as
            && !raw_as.trim().is_empty()
        {
            parts.push(format!("as {}", raw_as.trim()));
        }
        Ok(parts.join(" "))
    }
}

fn parse_hw_accel_param(raw: &str) -> Result<HardwareAccel, ApiError> {
    HardwareAccel::parse_str(raw).map_err(|message| {
        ApiError::from_s2(S2Error::Parse {
            message,
            hint: "Supported `hw` values: auto | on | off (e.g. `?hw=auto`, `?hw=on`, `?hw=off`)."
                .into(),
        })
    })
}

fn parse_bitrate_param(raw: &str) -> Result<u32, ApiError> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(ApiError::from_s2(S2Error::Parse {
            message: "empty `bitrate` value".into(),
            hint: "Specify kbps or Mbps between 64k and 100M (e.g. `?bitrate=4000`, `?bitrate=1500k`, `?bitrate=2.5M`)."
                .into(),
        }));
    }
    let (num_str, mult): (&str, f64) = if let Some(v) = s.strip_suffix("mbps") {
        (v, 1000.0)
    } else if let Some(v) = s.strip_suffix('m') {
        (v, 1000.0)
    } else if let Some(v) = s.strip_suffix("kbps") {
        (v, 1.0)
    } else if let Some(v) = s.strip_suffix('k') {
        (v, 1.0)
    } else {
        (s.as_str(), 1.0)
    };
    let amount: f64 = num_str.trim().parse().map_err(|_| {
        ApiError::from_s2(S2Error::Parse {
            message: format!("invalid `bitrate` value `{raw}`"),
            hint: "Specify kbps or Mbps between 64k and 100M (e.g. `?bitrate=4000`, `?bitrate=1500k`, `?bitrate=2.5M`)."
                .into(),
        })
    })?;
    if !amount.is_finite() || amount <= 0.0 {
        return Err(ApiError::from_s2(S2Error::Parse {
            message: format!("`bitrate` value `{raw}` must be strictly positive"),
            hint: "Specify a positive bitrate between 64k and 100M (e.g. `?bitrate=4M`).".into(),
        }));
    }
    let kbps = (amount * mult).round();
    if !kbps.is_finite() {
        return Err(ApiError::from_s2(S2Error::Parse {
            message: format!("`bitrate` value `{raw}` is out of range"),
            hint: "Specify a positive bitrate between 64k and 100M (e.g. `?bitrate=4M`).".into(),
        }));
    }
    Ok((kbps.clamp(64.0, 100_000.0)) as u32)
}

fn parse_on_off_param(clause: &str, raw: &str) -> Result<bool, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Ok(true),
        "off" | "false" | "0" | "no" => Ok(false),
        _ => Err(ApiError::from_s2(S2Error::Parse {
            message: format!("invalid `{clause}` value `{raw}`"),
            hint: format!("Supported values for `{clause}`: on | off (e.g. `?{clause}=off`)."),
        })),
    }
}

fn parse_bool_param(clause: &str, raw: &str) -> Result<bool, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(ApiError::from_s2(S2Error::Parse {
            message: format!("invalid `{clause}` value `{raw}`"),
            hint: format!("Supported values for `{clause}`: true | false (e.g. `?{clause}=true`)."),
        })),
    }
}

/// Returns `Some(enabled)` when `audio=` is a pure on/off toggle (`on`/`off`/`true`/`false`/`1`/`0`/`yes`/`no`/`none`),
/// or `None` when it names a live audio device target (`playback`, `mic`, `recording`, `playback/<id>`, etc.).
fn parse_audio_toggle_only(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Some(true),
        "off" | "false" | "0" | "no" | "none" => Some(false),
        _ => None,
    }
}

fn strip_leading_watch_keyword(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 5
        && trimmed[..5].eq_ignore_ascii_case("watch")
        && trimmed[5..].starts_with(char::is_whitespace)
    {
        trimmed[5..].trim_start()
    } else {
        trimmed
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_pipeline_query_overrides(
    pipeline: &mut PipelineSpec,
    params: &WatchQueryParams,
    parsed_hw: Option<HardwareAccel>,
    parsed_bitrate: Option<u32>,
    parsed_video: Option<bool>,
    parsed_loop: Option<bool>,
    parsed_as: Option<S2OutputFormat>,
    parsed_within: Option<Duration>,
) -> Result<(), ApiError> {
    if let Some(hw) = parsed_hw {
        pipeline.hw = hw;
    }
    if let Some(bitrate_kbps) = parsed_bitrate {
        pipeline.bitrate_kbps = Some(bitrate_kbps);
    }
    if let Some(out) = parsed_as {
        pipeline.output = out;
    }
    if let Some(take) = params.take {
        pipeline.take = Some(take);
    }
    if let Some(within) = parsed_within {
        pipeline.within = Some(within);
    }
    if let Some(mon) = params
        .monitor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for src in &mut pipeline.sources {
            if let PipelineSource::ScreenCapture { monitor_key, .. } = src
                && monitor_key.is_none()
            {
                *monitor_key = Some(mon.to_owned());
            }
        }
    }
    if let Some(video_on) = parsed_video {
        for src in &mut pipeline.sources {
            if let PipelineSource::FileMedia { video_enabled, .. } = src {
                *video_enabled = video_on;
            }
        }
    }
    if let Some(loop_on) = parsed_loop {
        for src in &mut pipeline.sources {
            if let PipelineSource::FileMedia { loop_media, .. } = src {
                *loop_media = loop_on;
            }
        }
    }
    if let Some(raw_audio) = params
        .audio
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let has_file_media = pipeline
            .sources
            .iter()
            .any(|s| matches!(s, PipelineSource::FileMedia { .. }));
        if has_file_media && let Some(enabled) = parse_audio_toggle_only(raw_audio) {
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { audio_enabled, .. } = src {
                    *audio_enabled = enabled;
                }
            }
        } else if let Some((device_key, direction)) = parse_audio_param(raw_audio)? {
            let gain = match params.gain {
                Some(g) => validate_gain_param(g)?,
                None => default_pipeline_audio_gain(),
            };
            let channels =
                parse_channels_param(params.channels.as_deref().or(params.layout.as_deref()))?;
            pipeline.sources.push(PipelineSource::Audio {
                device_key,
                direction,
                gain,
                channels,
            });
        }
    }
    Ok(())
}

fn validate_gain_param(gain: f32) -> Result<f32, ApiError> {
    if !gain.is_finite() || !(0.0..=4.0).contains(&gain) {
        return Err(ApiError::bad_request(
            "parse",
            format!("audio `gain` value `{gain}` out of range"),
            "Specify a finite linear gain multiplier between 0.0 and 4.0 (e.g. `?gain=0.7`).",
        ));
    }
    Ok(gain)
}

fn parse_channels_param(raw: Option<&str>) -> Result<Option<AudioChannelLayout>, ApiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    AudioChannelLayout::parse_str(trimmed)
        .map(Some)
        .map_err(|message| {
            ApiError::from_s2(S2Error::Parse {
                message,
                hint: "Supported layouts: mono, stereo, quad, 5.1, 7.1, native (e.g. `?channels=stereo`)."
                    .into(),
            })
        })
}

fn parse_audio_param(raw: &str) -> Result<Option<(Option<String>, AudioDirection)>, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let low = trimmed.to_ascii_lowercase();
    match low.as_str() {
        "false" | "none" | "off" | "0" => return Ok(None),
        "true"
        | "1"
        | "yes"
        | "on"
        | "playback"
        | "system"
        | "loopback"
        | "audio"
        | "audio/playback"
        | "audio.playback"
        | "audio.devices/playback"
        | "audio.devices.playback" => return Ok(Some((None, AudioDirection::Playback))),
        "mic"
        | "microphone"
        | "recording"
        | "input"
        | "audio/mic"
        | "audio/recording"
        | "audio.mic"
        | "audio.recording"
        | "audio.devices/recording"
        | "audio.devices/mic"
        | "audio.devices.recording" => return Ok(Some((None, AudioDirection::Recording))),
        _ => {}
    }

    for prefix in [
        "playback/",
        "audio/playback/",
        "audio.devices/playback/",
        "audio.devices.playback/",
    ] {
        if low.starts_with(prefix) {
            let id = trimmed[prefix.len()..].trim();
            if !id.is_empty() {
                return Ok(Some((Some(id.to_owned()), AudioDirection::Playback)));
            }
        }
    }
    for prefix in [
        "mic/",
        "recording/",
        "audio/mic/",
        "audio/recording/",
        "audio.devices/recording/",
        "audio.devices/mic/",
        "audio.devices.recording/",
    ] {
        if low.starts_with(prefix) {
            let id = trimmed[prefix.len()..].trim();
            if !id.is_empty() {
                return Ok(Some((Some(id.to_owned()), AudioDirection::Recording)));
            }
        }
    }

    Err(ApiError::bad_request(
        "parse",
        format!("invalid `audio` parameter `{raw}`"),
        "Supported values: `playback`, `mic`, `recording`, `true`, `none`, `playback/<id>`, or `mic/<id>`.",
    ))
}

/// Parses an HTTP `/api/watch/{*domain}` path representing a continuous audio stream target.
///
/// Returns `(device_key, direction, is_explicit_audio_stream_path)` where `is_explicit_audio_stream_path`
/// is `false` for paths that also double as structured Tier-0 topology watches (`audio`, `audio.devices`,
/// `audio.devices.playback`, `audio.devices.recording`) so SSE/CBOR/Protobuf topology watches remain untouched
/// unless a media format (`as=wav|aac|mp3|mp4`), `Accept` media MIME, or `gain` is requested.
fn parse_watch_audio_target(target_raw: &str) -> Option<(Option<String>, AudioDirection, bool)> {
    let trimmed = target_raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    if low.ends_with(".spectrum") {
        return None;
    }

    match low.as_str() {
        "audio"
        | "system.audio"
        | "audio.devices"
        | "system.audio.devices"
        | "audio.devices.playback"
        | "system.audio.devices.playback" => return Some((None, AudioDirection::Playback, false)),
        "audio.devices.recording" | "system.audio.devices.recording" => {
            return Some((None, AudioDirection::Recording, false));
        }
        "audio/playback"
        | "audio.playback"
        | "system.audio/playback"
        | "audio.devices/playback"
        | "system.audio.devices/playback" => return Some((None, AudioDirection::Playback, true)),
        "audio/mic"
        | "audio/recording"
        | "audio.mic"
        | "audio.recording"
        | "system.audio/mic"
        | "system.audio/recording"
        | "audio.devices/recording"
        | "audio.devices/mic"
        | "system.audio.devices/recording"
        | "system.audio.devices/mic" => return Some((None, AudioDirection::Recording, true)),
        _ => {}
    }

    for prefix in [
        "audio/playback/",
        "system.audio/playback/",
        "audio.devices/playback/",
        "system.audio.devices/playback/",
        "audio.devices.playback/",
        "system.audio.devices.playback/",
    ] {
        if low.starts_with(prefix) {
            let id = trimmed[prefix.len()..].trim();
            if !id.is_empty() {
                return Some((Some(id.to_owned()), AudioDirection::Playback, true));
            }
        }
    }
    for prefix in [
        "audio/mic/",
        "audio/recording/",
        "system.audio/mic/",
        "system.audio/recording/",
        "audio.devices/recording/",
        "audio.devices/mic/",
        "system.audio.devices/recording/",
        "system.audio.devices/mic/",
        "audio.devices.recording/",
        "system.audio.devices.recording/",
    ] {
        if low.starts_with(prefix) {
            let id = trimmed[prefix.len()..].trim();
            if !id.is_empty() {
                return Some((Some(id.to_owned()), AudioDirection::Recording, true));
            }
        }
    }
    for prefix in ["audio/", "system.audio/"] {
        if low.starts_with(prefix) {
            let id = trimmed[prefix.len()..].trim();
            if !id.is_empty() && !id.contains('/') {
                return Some((Some(id.to_owned()), AudioDirection::Playback, true));
            }
        }
    }
    None
}

fn normalize_pipeline_plus_separators(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
                out.push(ch);
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    out.push(ch);
                }
                '+' => out.push_str(" + "),
                _ => out.push(ch),
            },
        }
    }
    out
}

fn media_format_from_accept(accept_header: Option<&str>) -> Option<S2OutputFormat> {
    let raw = accept_header?;
    let mut best: Option<(S2OutputFormat, f32)> = None;
    for part in raw.split(',') {
        let mut segments = part.split(';');
        let media = segments.next().unwrap_or("").trim().to_ascii_lowercase();
        let mut q = 1.0f32;
        for param in segments {
            let p = param.trim();
            if let Some(val) = p
                .strip_prefix("q=")
                .or_else(|| p.strip_prefix("Q="))
                && let Ok(parsed) = val.trim().parse::<f32>()
            {
                q = parsed;
            }
        }
        if q <= 0.0 {
            continue;
        }
        let fmt = match media.as_str() {
            "video/mp4" => Some(S2OutputFormat::VideoMp4),
            "audio/wav" | "audio/x-wav" => Some(S2OutputFormat::AudioWav),
            "audio/aac" | "audio/mp4" => Some(S2OutputFormat::AudioAac),
            "audio/mpeg" | "audio/mp3" => Some(S2OutputFormat::AudioMp3),
            _ => None,
        };
        if let Some(f) = fmt
            && best.is_none_or(|(_, cur_q)| q > cur_q)
        {
            best = Some((f, q));
        }
    }
    best.map(|(f, _)| f)
}

fn query_mentions_every(query: &str) -> bool {
    query.split_whitespace().any(|tok| {
        let low = tok.to_ascii_lowercase();
        matches!(low.as_str(), "every" | "--every" | "interval")
            || low.starts_with("every=")
            || low.starts_with("--every=")
            || low.starts_with("interval=")
    })
}

fn stream_event_kind_str(kind: StreamEventKind) -> &'static str {
    match kind {
        StreamEventKind::snapshot => "snapshot",
        StreamEventKind::added => "added",
        StreamEventKind::changed => "changed",
        StreamEventKind::removed => "removed",
        StreamEventKind::heartbeat => "heartbeat",
    }
}

fn watch_codec_entity(spec: &WatchSpec) -> Option<&'static str> {
    if spec.spectrum.is_some() {
        Some("audio.spectrum")
    } else if spec.display.is_some() {
        Some("display.capture")
    } else if let Some(ref ns) = spec.namespace {
        ns.codec_entity()
    } else {
        Some(spec.domain.name())
    }
}

fn is_console_watch_path(path: &NamespacePath) -> bool {
    (path.item_key.is_none() && path.canonical == "system.console")
        || (path.collection.as_deref() == Some("system.console")
            && path.member.is_none()
            && path.item_key.is_some())
}

fn is_spectrum_watch_path(path: &NamespacePath) -> bool {
    if path.item_key.is_none() && path.canonical == "system.audio.spectrum" {
        return true;
    }
    matches!(
        (
            path.collection.as_deref(),
            path.item_key.as_ref(),
            path.member.as_deref(),
        ),
        (
            Some(
                "system.audio.devices.playback"
                    | "system.audio.devices.recording"
                    | "system.audio.devices"
            ),
            Some(_),
            Some("spectrum"),
        )
    )
}

fn streaming_response_with_headers(content_type: &'static str, body: Body) -> Response {
    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    response
}

fn build_multipart_display_response(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Result<Response, ApiError> {
    let is_single_file = spec
        .pipeline
        .as_ref()
        .is_some_and(|p| p.single_file_image().is_some() || p.single_file_media_visual().is_some());
    if spec.display.is_none() && !is_single_file {
        return Err(ApiError::bad_request(
            "parse",
            "multipart/x-mixed-replace streaming is only supported for display capture or reactive image file targets",
            "Use GET /api/watch/display.capture?as=multipart/x-mixed-replace or GET /api/watch/pipeline?src=file://./pic.ppm&as=mjpeg.",
        ));
    }

    let raw_stream = engine.subscribe_display_raw(spec);
    let byte_stream = futures_util::stream::unfold(
        (raw_stream, 0u64),
        |(mut raw_stream, mut seq)| async move {
            let item = raw_stream.next().await?;
            match item {
                Ok(packet) => {
                    seq += 1;
                    let frame = &packet.frame;
                    let header_block = format!(
                        "--s2-frame\r\n\
                         Content-Type: {}\r\n\
                         Content-Length: {}\r\n\
                         X-S2-Seq: {}\r\n\
                         X-S2-Monitor: {}\r\n\
                         X-S2-Width: {}\r\n\
                         X-S2-Height: {}\r\n\
                         X-S2-Native-Width: {}\r\n\
                         X-S2-Native-Height: {}\r\n\
                         X-S2-Mode: {}\r\n\
                         X-S2-Encoder: {}\r\n\
                         X-S2-Motion: {:.4}\r\n\
                         X-S2-Changed-Pct: {:.2}\r\n\
                         X-S2-Luma: {:.4}\r\n\
                         X-S2-Dominant-Color: {}\r\n\
                         \r\n",
                        frame.mime,
                        packet.raw_bytes.len(),
                        seq,
                        frame.monitor_id,
                        frame.width,
                        frame.height,
                        frame.native_width,
                        frame.native_height,
                        frame.mode,
                        frame.encoder,
                        frame.motion,
                        frame.changed_pct,
                        frame.luma,
                        frame.dominant_color,
                    );
                    let mut chunk =
                        Vec::with_capacity(header_block.len() + packet.raw_bytes.len() + 2);
                    chunk.extend_from_slice(header_block.as_bytes());
                    chunk.extend_from_slice(&packet.raw_bytes);
                    chunk.extend_from_slice(b"\r\n");
                    Some((Ok::<Bytes, Infallible>(Bytes::from(chunk)), (raw_stream, seq)))
                }
                Err(_) => None,
            }
        },
    );

    Ok(streaming_response_with_headers(
        "multipart/x-mixed-replace; boundary=s2-frame",
        Body::from_stream(byte_stream),
    ))
}

fn build_cbor_seq_watch_response(engine: Arc<S2Engine>, spec: WatchSpec) -> Response {
    if spec.display.is_some() {
        let raw_stream = engine.subscribe_display_raw(spec);
        let byte_stream = futures_util::stream::unfold(
            (raw_stream, 0u64),
            |(mut raw_stream, mut seq)| async move {
                let item = raw_stream.next().await?;
                match item {
                    Ok(packet) => {
                        seq += 1;
                        let mut meta = match serde_json::to_value(&packet.frame) {
                            Ok(Value::Object(map)) => map,
                            _ => serde_json::Map::new(),
                        };
                        meta.remove("data_b64");
                        meta.insert("seq".into(), json!(seq));
                        meta.insert("domain".into(), json!("system.display.capture"));
                        meta.insert(
                            "event".into(),
                            json!(if seq == 1 { "snapshot" } else { "changed" }),
                        );
                        let bytes = cbor::encode_cbor_map_with_bytes(
                            &meta,
                            &[("data", packet.raw_bytes.as_slice())],
                        );
                        Some((Ok::<Bytes, Infallible>(Bytes::from(bytes)), (raw_stream, seq)))
                    }
                    Err(_) => None,
                }
            },
        );
        return streaming_response_with_headers(
            WireFormat::CborSeq.as_mime(),
            Body::from_stream(byte_stream),
        );
    }

    let raw_stream = engine.watch(spec);
    let byte_stream = futures_util::stream::unfold(raw_stream, |mut raw_stream| async move {
        let item = raw_stream.next().await?;
        match item {
            Ok(ev) => {
                let val = serde_json::to_value(&ev).unwrap_or(Value::Null);
                let bytes = cbor::encode_cbor_seq_item(&val);
                Some((Ok::<Bytes, Infallible>(Bytes::from(bytes)), raw_stream))
            }
            Err(_) => None,
        }
    });

    streaming_response_with_headers(WireFormat::CborSeq.as_mime(), Body::from_stream(byte_stream))
}

fn build_protobuf_watch_response(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Result<Response, ApiError> {
    let Some(schema) = watch_codec_entity(&spec).and_then(|e| s2_codec().codec().schema(e)) else {
        let entity_label = spec
            .namespace
            .as_ref()
            .map_or(spec.domain.name(), |ns| ns.canonical.as_str());
        return Err(ApiError::bad_request(
            "parse",
            format!("protobuf streaming is not supported for `{entity_label}`"),
            "Inspect registered protobuf entities via GET /api/describe/codec.",
        ));
    };

    if spec.display.is_some() {
        let raw_stream = engine.subscribe_display_raw(spec);
        let byte_stream = futures_util::stream::unfold(raw_stream, move |mut raw_stream| async move {
            loop {
                let item = raw_stream.next().await?;
                match item {
                    Ok(packet) => {
                        let scalar_val = match serde_json::to_value(packet.frame.to_scalar()) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        if let Ok(encoded) = protobuf::encode_protobuf_row(schema, &scalar_val) {
                            let framed = protobuf::encode_protobuf_delimited(&encoded);
                            return Some((
                                Ok::<Bytes, Infallible>(Bytes::from(framed)),
                                raw_stream,
                            ));
                        }
                    }
                    Err(_) => return None,
                }
            }
        });
        return Ok(streaming_response_with_headers(
            WireFormat::Protobuf.as_mime(),
            Body::from_stream(byte_stream),
        ));
    }

    let raw_stream = engine.watch(spec);
    let byte_stream = futures_util::stream::unfold(raw_stream, move |mut raw_stream| async move {
        loop {
            let item = raw_stream.next().await?;
            match item {
                Ok(ev) => {
                    if let Ok(encoded) = protobuf::encode_protobuf_row(schema, &ev.row) {
                        let framed = protobuf::encode_protobuf_delimited(&encoded);
                        return Some((Ok::<Bytes, Infallible>(Bytes::from(framed)), raw_stream));
                    }
                }
                Err(_) => return None,
            }
        }
    });

    Ok(streaming_response_with_headers(
        WireFormat::Protobuf.as_mime(),
        Body::from_stream(byte_stream),
    ))
}

fn build_ndjson_watch_response(engine: Arc<S2Engine>, spec: WatchSpec) -> Response {
    let raw_stream = engine.watch(spec);
    let byte_stream = futures_util::stream::unfold(raw_stream, |mut raw_stream| async move {
        let item = raw_stream.next().await?;
        match item {
            Ok(ev) => {
                let mut line = serde_json::to_vec(&ev).unwrap_or_else(|_| b"{}".to_vec());
                line.push(b'\n');
                Some((Ok::<Bytes, Infallible>(Bytes::from(line)), raw_stream))
            }
            Err(_) => None,
        }
    });
    streaming_response_with_headers(WireFormat::Ndjson.as_mime(), Body::from_stream(byte_stream))
}

struct MediaPipelineStreamState {
    sub: MediaPipelineSubscription,
    init_pending: Option<Arc<Vec<u8>>>,
    take: Option<usize>,
    emitted: usize,
    deadline: Option<tokio::time::Instant>,
}

async fn stream_media_pipeline_response(
    engine: Arc<S2Engine>,
    pipeline: PipelineSpec,
) -> Result<Response, ApiError> {
    let take = pipeline.take;
    let deadline = pipeline.within.map(|d| tokio::time::Instant::now() + d);
    let sub =
        run_engine_blocking(engine, move |eng| eng.subscribe_media_pipeline(pipeline)).await?;

    let mime = sub.mime;
    let encoder = sub.encoder.clone();
    let init_pending = (!sub.init_segment.is_empty()).then(|| Arc::clone(&sub.init_segment));

    let init_state = MediaPipelineStreamState {
        sub,
        init_pending,
        take,
        emitted: 0,
        deadline,
    };

    let byte_stream = futures_util::stream::unfold(init_state, |mut st| async move {
        if let Some(init) = st.init_pending.take() {
            return Some((Ok::<Bytes, Infallible>(Bytes::copy_from_slice(&init)), st));
        }
        loop {
            if st.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            let recv_outcome = if let Some(dl) = st.deadline {
                match tokio::time::timeout_at(dl, st.sub.rx.recv()).await {
                    Ok(res) => res,
                    Err(_) => return None,
                }
            } else {
                st.sub.rx.recv().await
            };

            match recv_outcome {
                Ok(chunk_arc) => match chunk_arc.as_ref() {
                    Ok(chunk) => {
                        if chunk.bytes.is_empty() {
                            continue;
                        }
                        st.emitted += 1;
                        return Some((
                            Ok::<Bytes, Infallible>(Bytes::copy_from_slice(&chunk.bytes)),
                            st,
                        ));
                    }
                    Err(_) => return None,
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    let mut response = Response::new(Body::from_stream(byte_stream));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    if let Ok(enc_val) = header::HeaderValue::from_str(&encoder) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-s2-encoder"), enc_val);
    }
    Ok(response)
}

async fn dispatch_media_pipeline_response(
    state: &AppState,
    pipeline: PipelineSpec,
    caller_ring: TrustRing,
) -> Result<Response, ApiError> {
    pipeline.validate()?;
    check_pipeline_policy(
        state.engine.as_ref(),
        &pipeline,
        caller_ring,
        state.is_effective_read_only(),
    )?;

    if pipeline.output == S2OutputFormat::Wire(WireFormat::MultipartMixedReplace) {
        if pipeline.single_file_image().is_some() || pipeline.single_file_media_visual().is_some() {
            return build_multipart_display_response(
                Arc::clone(&state.engine),
                WatchSpec::for_pipeline(pipeline),
            );
        }
        if pipeline.sources.len() == 1
            && let PipelineSource::ScreenCapture {
                monitor_key,
                width,
                mode,
                interval,
                motion_filter,
            } = &pipeline.sources[0]
        {
            let mut disp_spec = WatchSpec::for_display(DisplayWatchTarget {
                monitor_key: monitor_key.clone(),
                is_preview: false,
                options: DisplayCaptureOptions {
                    width: *width,
                    mode: *mode,
                    compression: DisplayCompression::Auto,
                },
            });
            disp_spec.interval = *interval;
            disp_spec.take = pipeline.take;
            disp_spec.within = pipeline.within;
            if let Some(mf) = motion_filter {
                disp_spec.wire_query = mf.clone();
            }
            disp_spec.output_format = Some(pipeline.output);
            return build_multipart_display_response(Arc::clone(&state.engine), disp_spec);
        }
    }

    stream_media_pipeline_response(Arc::clone(&state.engine), pipeline).await
}

async fn watch_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    Path(raw_domain): Path<String>,
    Query(params): Query<WatchQueryParams>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let target_raw = raw_domain.trim().trim_start_matches('/');
    let base_q = params.base_watch_query();
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    let accept_media = media_format_from_accept(accept);

    let parsed_compression = match params
        .compression
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_c) => Some(parse_display_compression_param(raw_c)?),
        None => None,
    };
    let parsed_as = match params.r#as.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_as) => Some(S2OutputFormat::parse(raw_as)?),
        None => None,
    };
    let parsed_within = match params
        .within
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_w) => Some(parse_duration(raw_w)?),
        None => None,
    };
    let parsed_hw = match params.hw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_hw) => Some(parse_hw_accel_param(raw_hw)?),
        None => None,
    };
    let parsed_bitrate = match params
        .bitrate
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_br) => Some(parse_bitrate_param(raw_br)?),
        None => None,
    };
    let parsed_video = match params
        .video
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_v) => Some(parse_on_off_param("video", raw_v)?),
        None => None,
    };
    let parsed_loop = match params
        .loop_media
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_l) => Some(parse_bool_param("loop", raw_l)?),
        None => None,
    };

    // Pattern A: `GET /api/watch/pipeline?src=...&as=mp4` OR `GET /api/watch/pipeline?q=watch '...' as mp4`
    if target_raw.eq_ignore_ascii_case("pipeline") {
        let src_opt = params
            .src
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let q_opt = params.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let (raw_src, include_q) = match (src_opt, q_opt) {
            (Some(s), _) => (s, true),
            (None, Some(q)) => (strip_leading_watch_keyword(q), false),
            (None, None) => {
                return Err(ApiError::bad_request(
                    "parse",
                    "GET /api/watch/pipeline requires a `?src=...` or `?q=...` media pipeline expression",
                    "Example: GET /api/watch/pipeline?src=screen.capture%20%2B%20audio&as=mp4 or GET /api/watch/pipeline?q=watch%20'.%2Fclip.mkv'%20as%20mp4.",
                ));
            }
        };
        let norm_src = normalize_pipeline_plus_separators(raw_src);
        let extra_q = params.pipeline_extra_query(include_q)?;
        let mut parsed_spec = parse_pipeline_query_str(&norm_src, &extra_q)?;
        let mut pipeline = parsed_spec.pipeline.take().ok_or_else(|| {
            ApiError::bad_request(
                "parse",
                "failed to resolve media pipeline specification",
                "Specify a valid media source expression in `?src=...` or `?q=...`.",
            )
        })?;
        apply_pipeline_query_overrides(
            &mut pipeline,
            &params,
            parsed_hw,
            parsed_bitrate,
            parsed_video,
            parsed_loop,
            parsed_as,
            parsed_within,
        )?;
        let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
        return dispatch_media_pipeline_response(&state, pipeline, caller_ring).await;
    }

    // Pattern D: Direct multi-track path containing `+` (e.g. `/api/watch/screen.capture+audio?width=640&every=30hz&as=mp4`)
    if target_raw.contains('+') {
        let norm_src = normalize_pipeline_plus_separators(target_raw);
        let extra_q = params.pipeline_extra_query(true)?;
        let mut parsed_spec = parse_pipeline_query_str(&norm_src, &extra_q)?;
        let mut pipeline = parsed_spec.pipeline.take().ok_or_else(|| {
            ApiError::bad_request(
                "parse",
                "failed to resolve composed media pipeline specification",
                "Example: GET /api/watch/screen.capture+audio?width=640&every=30hz&as=mp4.",
            )
        })?;
        apply_pipeline_query_overrides(
            &mut pipeline,
            &params,
            parsed_hw,
            parsed_bitrate,
            parsed_video,
            parsed_loop,
            parsed_as,
            parsed_within,
        )?;
        let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
        return dispatch_media_pipeline_response(&state, pipeline, caller_ring).await;
    }

    // Pattern C: Continuous audio pipelines (`/api/watch/audio?as=wav|aac|mp3`, `audio/playback`, `audio/mic`,
    // `audio.devices/playback`, `audio.devices/recording`, etc.)
    if let Some((device_key, direction, is_explicit_audio_path)) =
        parse_watch_audio_target(target_raw)
    {
        let requested_media = parsed_as
            .filter(|f| f.is_media_stream())
            .or_else(|| accept_media.filter(|f| f.is_media_stream()));
        if is_explicit_audio_path || requested_media.is_some() || params.gain.is_some() {
            let gain = match params.gain {
                Some(g) => validate_gain_param(g)?,
                None => default_pipeline_audio_gain(),
            };
            let channels =
                parse_channels_param(params.channels.as_deref().or(params.layout.as_deref()))?;
            let output = parsed_as.or(accept_media).unwrap_or(S2OutputFormat::AudioWav);
            let pipeline = PipelineSpec {
                sources: vec![PipelineSource::Audio {
                    device_key,
                    direction,
                    gain,
                    channels,
                }],
                output,
                take: params.take,
                within: parsed_within,
                hw: parsed_hw.unwrap_or(HardwareAccel::Auto),
                bitrate_kbps: parsed_bitrate,
            };
            let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
            return dispatch_media_pipeline_response(&state, pipeline, caller_ring).await;
        }
    }

    let mut spec = if let Some(canonical) = CanonicalDomain::parse(target_raw) {
        let mut s = parse_watch_query_str(canonical, &base_q)?;
        if let Some(ref k) = params.key
            && !k.trim().is_empty()
        {
            s.point_key = Some(k.trim().to_owned());
        }
        s
    } else {
        match NamespacePath::parse(target_raw) {
            Ok(ns_path) if display_capture_kind(&ns_path).is_some() => {
                let mut s = parse_display_watch_query_str(target_raw, &base_q)?;
                if let Some(ref mut disp) = s.display {
                    if let Some(ref raw_w) = params.width
                        && !raw_w.trim().is_empty()
                    {
                        disp.options.width = Some(parse_display_width_param(raw_w)?);
                    }
                    if let Some(ref raw_m) = params.mode
                        && !raw_m.trim().is_empty()
                    {
                        disp.options.mode = parse_display_mode_param(raw_m)?;
                    }
                    if let Some(comp) = parsed_compression {
                        disp.options.compression = comp;
                    }
                    if let Some(ref mon) = params.monitor
                        && !mon.trim().is_empty()
                    {
                        disp.monitor_key = Some(mon.trim().to_owned());
                    }
                }

                // Pattern B: `GET /api/watch/display.capture?...&as=mp4` (and `screen.capture`,
                // `screen.capture/mon-1`, `display.preview`) with optional `&audio=playback|mic`
                let extra_audio = match params.audio.as_deref() {
                    Some(raw_a) => parse_audio_param(raw_a)?,
                    None => None,
                };
                let effective_display_as = parsed_as.or(s.output_format).or(accept_media);
                if effective_display_as.is_some_and(S2OutputFormat::is_media_stream)
                    || extra_audio.is_some()
                {
                    let disp = s.display.expect("display target present");
                    let interval = if let Some(ref raw_every) = params.every
                        && !raw_every.trim().is_empty()
                    {
                        parse_duration(raw_every)?
                    } else if query_mentions_every(&base_q) {
                        s.interval
                    } else {
                        default_pipeline_video_interval()
                    };
                    let motion_filter = s.wire_query.filter.as_ref().map(|_| s.wire_query.clone());
                    let mut sources = vec![PipelineSource::ScreenCapture {
                        monitor_key: disp.monitor_key,
                        width: disp.options.width,
                        mode: disp.options.mode,
                        interval,
                        motion_filter,
                    }];
                    if let Some((device_key, direction)) = extra_audio {
                        let gain = match params.gain {
                            Some(g) => validate_gain_param(g)?,
                            None => default_pipeline_audio_gain(),
                        };
                        let channels = parse_channels_param(
                            params.channels.as_deref().or(params.layout.as_deref()),
                        )?;
                        sources.push(PipelineSource::Audio {
                            device_key,
                            direction,
                            gain,
                            channels,
                        });
                    }
                    let output = effective_display_as.unwrap_or(S2OutputFormat::VideoMp4);
                    let pipeline = PipelineSpec {
                        sources,
                        output,
                        take: params.take.or(s.take),
                        within: parsed_within.or(s.within),
                        hw: parsed_hw.unwrap_or(HardwareAccel::Auto),
                        bitrate_kbps: parsed_bitrate,
                    };
                    let caller_ring =
                        resolve_caller_ring(&state.engine, connect_info, &headers).await;
                    return dispatch_media_pipeline_response(&state, pipeline, caller_ring).await;
                }

                s
            }
            Ok(ns_path) if is_console_watch_path(&ns_path) => {
                parse_console_watch_query_str(target_raw, &base_q)?
            }
            Ok(ns_path) if is_spectrum_watch_path(&ns_path) => {
                let mut s = parse_spectrum_watch_query_str(target_raw, &base_q)?;
                if let Some(ref mut sp) = s.spectrum {
                    if let Some(bins) = params.bins {
                        sp.options.bins =
                            SpectrumOptions::validate_bins(bins).map_err(|message| {
                                ApiError::from_s2(S2Error::Parse {
                                    message,
                                    hint: "Supported bin counts: 3, 8, 16, 24, 32 (e.g. `?bins=24`)."
                                        .into(),
                                })
                            })?;
                    }
                    if let Some(ref layout) = params.layout
                        && !layout.trim().is_empty()
                    {
                        sp.options.layout =
                            AudioChannelLayout::parse_str(layout).map_err(|message| {
                                ApiError::from_s2(S2Error::Parse {
                                    message,
                                    hint: "Supported layouts: mono, stereo, quad, 5.1, 7.1, native (e.g. `?layout=stereo`).".into(),
                                })
                            })?;
                    }
                }
                s
            }
            Ok(_) => parse_namespace_watch_query_str(target_raw, &base_q)?,
            Err(message)
                if target_raw.contains('.')
                    || target_raw.contains('/')
                    || target_raw.contains('[') =>
            {
                return Err(ApiError::from_s2(S2Error::Parse {
                    message,
                    hint: "Use canonical `system.*` paths or Tier-0 monikers (events, audio, appearance, clock/time, clipboard/clip, display/displays/screen/screens).".into(),
                }));
            }
            Err(_) => {
                let canonical = parse_domain_or_404(target_raw)?;
                parse_watch_query_str(canonical, &base_q)?
            }
        }
    };

    if let Some(take) = params.take {
        spec.take = Some(take);
    }
    if let Some(within) = parsed_within {
        spec.within = Some(within);
    }
    if let Some(ref every) = params.every
        && !every.trim().is_empty()
    {
        spec.interval = parse_duration(every)?;
    }
    if params.no_initial.is_some() || params.changes_only.is_some() {
        spec.no_initial =
            params.no_initial.unwrap_or(false) || params.changes_only.unwrap_or(false);
    }
    if let Some(fmt) = parsed_as {
        spec.output_format = Some(fmt);
    }

    // Handle `GET /api/watch/audio?q=as%20wav` (where media format was supplied inside `?q=`)
    if let Some(fmt) = spec.output_format.filter(|f| f.is_media_stream())
        && let Some((device_key, direction, _)) = parse_watch_audio_target(target_raw)
    {
        let gain = match params.gain {
            Some(g) => validate_gain_param(g)?,
            None => default_pipeline_audio_gain(),
        };
        let channels =
            parse_channels_param(params.channels.as_deref().or(params.layout.as_deref()))?;
        let pipeline = PipelineSpec {
            sources: vec![PipelineSource::Audio {
                device_key,
                direction,
                gain,
                channels,
            }],
            output: fmt,
            take: spec.take,
            within: spec.within,
            hw: parsed_hw.unwrap_or(HardwareAccel::Auto),
            bitrate_kbps: parsed_bitrate,
        };
        let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
        return dispatch_media_pipeline_response(&state, pipeline, caller_ring).await;
    }

    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    dispatch_watch_spec_response(&state, spec, caller_ring, accept).await
}

async fn dispatch_watch_spec_response(
    state: &AppState,
    mut spec: WatchSpec,
    caller_ring: TrustRing,
    accept: Option<&str>,
) -> Result<Response, ApiError> {
    if let Some(mut pipeline) = spec.pipeline.take() {
        if pipeline.take.is_none() {
            pipeline.take = spec.take;
        }
        if pipeline.within.is_none() {
            pipeline.within = spec.within;
        }
        return dispatch_media_pipeline_response(state, pipeline, caller_ring).await;
    }

    // Enforce Stream capability policy BEFORE opening ANY stream (SSE, Multipart, CBOR-Seq, or Protobuf).
    let policy_target = watch_policy_target(&spec);
    state.engine.check_policy(
        &policy_target,
        PolicyVerb::Stream,
        caller_ring,
        state.is_effective_read_only(),
    )?;

    let resolved_wire = spec
        .output_format
        .and_then(S2OutputFormat::as_wire_format)
        .or_else(|| accept.and_then(WireFormat::from_accept_header));

    match resolved_wire {
        Some(WireFormat::MultipartMixedReplace) => {
            return build_multipart_display_response(Arc::clone(&state.engine), spec);
        }
        Some(WireFormat::CborSeq | WireFormat::Cbor) => {
            return Ok(build_cbor_seq_watch_response(Arc::clone(&state.engine), spec));
        }
        Some(WireFormat::Protobuf) => {
            return build_protobuf_watch_response(Arc::clone(&state.engine), spec);
        }
        Some(WireFormat::Ndjson) => {
            return Ok(build_ndjson_watch_response(Arc::clone(&state.engine), spec));
        }
        Some(WireFormat::ProtoSchema) => {
            let Some(entity) = watch_codec_entity(&spec) else {
                let target = spec
                    .namespace
                    .as_ref()
                    .map_or(spec.domain.name(), |ns| ns.canonical.as_str());
                return Err(ApiError::bad_request(
                    "parse",
                    format!("proto3 schema is not available for `{target}`"),
                    "Inspect registered protobuf entities via GET /api/describe/codec.",
                ));
            };
            return proto_schema_response(state.engine.as_ref(), entity);
        }
        None | Some(WireFormat::Sse | WireFormat::Json) => {}
    }

    if spec.console.is_some() {
        let diff_stream = state.engine.watch_console(spec);
        let sse_stream = diff_stream
            .map(|item| -> Result<Event, Infallible> {
                match item {
                    Ok(diff) => {
                        let data = serde_json::to_string(&diff).unwrap_or_else(|_| "{}".into());
                        Ok(Event::default()
                            .event("console_diff")
                            .id(diff.seq.to_string())
                            .data(data))
                    }
                    Err(err) => {
                        let api_err = ApiError::from_s2(err);
                        let data =
                            serde_json::to_string(&api_err.body).unwrap_or_else(|_| "{}".into());
                        Ok(Event::default().event("s2_error").data(data))
                    }
                }
            })
            .chain(futures_util::stream::once(async {
                Ok(Event::default()
                    .event("done")
                    .data(r#"{"reason":"complete"}"#))
            }));

        let mut response = Sse::new(sse_stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive"))
            .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-cache"),
        );
        response.headers_mut().insert(
            header::HeaderName::from_static("x-accel-buffering"),
            header::HeaderValue::from_static("no"),
        );
        return Ok(response);
    }

    let raw_stream = state.engine.watch(spec);
    let sse_stream = raw_stream
        .map(|item| -> Result<Event, Infallible> {
            match item {
                Ok(ev) => {
                    let kind = stream_event_kind_str(ev.event);
                    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                    Ok(Event::default().event(kind).id(ev.seq.to_string()).data(data))
                }
                Err(err) => {
                    let api_err = ApiError::from_s2(err);
                    let data = serde_json::to_string(&api_err.body).unwrap_or_else(|_| "{}".into());
                    Ok(Event::default().event("s2_error").data(data))
                }
            }
        })
        .chain(futures_util::stream::once(async {
            Ok(Event::default()
                .event("done")
                .data(r#"{"reason":"complete"}"#))
        }));

    let mut response = Sse::new(sse_stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive"))
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    Ok(response)
}

// ============================================================================
// Streamable HTTP JSON-RPC 2.0 MCP Endpoint (`POST /mcp`)
// ============================================================================

const MCP_DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const MCP_SERVER_NAME: &str = "s2-semantic-substrate";
const MCP_SERVER_INSTRUCTIONS: &str = "Use s2_discover(mode='help'|'describe'|'ask') for cold zero-I/O schema/intent lookup, then s2_exec(cmd=...) for Shell-Native LINQ queries, host doctor audits, or --dry-run plans.";

const MCP_ERR_PARSE: i64 = -32700;
const MCP_ERR_INVALID_REQUEST: i64 = -32600;
const MCP_ERR_METHOD_NOT_FOUND: i64 = -32601;
const MCP_ERR_INVALID_PARAMS: i64 = -32602;
const MCP_ERR_INTERNAL: i64 = -32603;

#[derive(Clone, Copy, Debug)]
struct McpSafetyState {
    read_only_clamp: bool,
    effective_read_only: bool,
}

async fn mcp_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    body: String,
) -> Response {
    let caller_ring = resolve_caller_ring(&state.engine, connect_info, &headers).await;
    let safety = McpSafetyState {
        read_only_clamp: state.opts.read_only,
        effective_read_only: state.is_effective_read_only(),
    };
    let engine = state.engine;
    let outcome = tokio::task::spawn_blocking(move || {
        handle_mcp_jsonrpc(engine.as_ref(), safety, caller_ring, &body)
    })
    .await;

    match outcome {
        Ok(Some(resp)) => Json(resp).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(err) => Json(mcp_jsonrpc_error(
            Value::Null,
            MCP_ERR_INTERNAL,
            "Internal error",
            Some(json!(format!("worker task failed: {err}"))),
        ))
        .into_response(),
    }
}

fn handle_mcp_jsonrpc(
    engine: &S2Engine,
    safety: McpSafetyState,
    caller_ring: TrustRing,
    raw: &str,
) -> Option<Value> {
    let val: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            return Some(mcp_jsonrpc_error(
                Value::Null,
                MCP_ERR_PARSE,
                "Parse error",
                Some(json!(err.to_string())),
            ));
        }
    };

    let Some(obj) = val.as_object() else {
        return Some(mcp_jsonrpc_error(
            Value::Null,
            MCP_ERR_INVALID_REQUEST,
            "Invalid Request: expected JSON object",
            None,
        ));
    };

    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(mcp_jsonrpc_error(
            id.unwrap_or(Value::Null),
            MCP_ERR_INVALID_REQUEST,
            "Invalid Request: missing `method`",
            None,
        ));
    };

    if method == "notifications/initialized" || id.is_none() {
        return None;
    }

    let id = id.unwrap_or(Value::Null);
    let params = obj.get("params");

    match method {
        "initialize" => {
            let protocol_version = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(MCP_DEFAULT_PROTOCOL_VERSION);
            Some(mcp_jsonrpc_result(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": MCP_SERVER_NAME,
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": MCP_SERVER_INSTRUCTIONS
                }),
            ))
        }
        "ping" => Some(mcp_jsonrpc_result(id, json!({}))),
        "tools/list" => Some(mcp_jsonrpc_result(id, mcp_tools_list_payload())),
        "tools/call" => Some(handle_mcp_tools_call(engine, safety, caller_ring, id, params)),
        _ => Some(mcp_jsonrpc_error(
            id,
            MCP_ERR_METHOD_NOT_FOUND,
            "Method not found",
            Some(json!({ "method": method })),
        )),
    }
}

fn mcp_tools_list_payload() -> Value {
    json!({
        "tools": [
            {
                "name": "s2_discover",
                "description": "Cold zero-I/O discovery for S² host substrate: help guide, domain schemas/enums, or natural-language intent lookup.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "mode": {
                            "type": "string",
                            "enum": ["help", "describe", "ask"]
                        },
                        "domain": {
                            "type": "string",
                            "description": "Optional domain for mode=describe (e.g. devices, services, memory)"
                        },
                        "intent": {
                            "type": "string",
                            "description": "Natural-language goal for mode=ask"
                        }
                    },
                    "required": ["mode"]
                }
            },
            {
                "name": "s2_exec",
                "description": "Execute a Shell-Native LINQ command (e.g. 'this', 'doctor', 'lan cards', 'lan/all suitable inference vram=12GiB ram=16GiB', 'service Spooler restart --dry-run') or structured wire_query against S².",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "cmd": {
                            "type": "string",
                            "description": "Shell-Native LINQ command string"
                        },
                        "domain": {
                            "type": "string",
                            "description": "Target domain when using wire_query instead of cmd"
                        },
                        "point_key": {
                            "type": "string",
                            "description": "Optional O(1) key lookup"
                        },
                        "wire_query": {
                            "type": "object",
                            "description": "Optional linqr-wire WireQuery JSON AST"
                        }
                    }
                }
            }
        ]
    })
}

fn handle_mcp_tools_call(
    engine: &S2Engine,
    safety: McpSafetyState,
    caller_ring: TrustRing,
    id: Value,
    params: Option<&Value>,
) -> Value {
    let Some(params_obj) = params.and_then(Value::as_object) else {
        return mcp_jsonrpc_error(
            id,
            MCP_ERR_INVALID_PARAMS,
            "Invalid params: expected object with `name`",
            None,
        );
    };

    let Some(name) = params_obj.get("name").and_then(Value::as_str) else {
        return mcp_jsonrpc_error(
            id,
            MCP_ERR_INVALID_PARAMS,
            "Invalid params: missing tool `name`",
            None,
        );
    };

    let empty_args = serde_json::Map::new();
    let args = match params_obj.get("arguments") {
        None | Some(Value::Null) => &empty_args,
        Some(Value::Object(map)) => map,
        Some(_) => {
            return mcp_jsonrpc_result(
                id,
                mcp_tool_error("invalid `arguments`: expected a JSON object"),
            );
        }
    };

    let result = match name {
        "s2_discover" => call_mcp_s2_discover(engine, args),
        "s2_exec" => call_mcp_s2_exec(engine, safety, caller_ring, args),
        _ => mcp_tool_error(&format!(
            "unknown tool `{name}`; available tools: s2_discover, s2_exec"
        )),
    };

    mcp_jsonrpc_result(id, result)
}

fn call_mcp_s2_discover(engine: &S2Engine, args: &serde_json::Map<String, Value>) -> Value {
    let Some(mode) = args.get("mode").and_then(Value::as_str) else {
        return mcp_tool_error(
            "missing required `mode` argument; expected one of: \"help\", \"describe\", \"ask\"",
        );
    };

    match mode.trim().to_ascii_lowercase().as_str() {
        "help" => mcp_tool_response(&S2Response::Help(engine.help())),
        "describe" => {
            let domain_arg = args
                .get("domain")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            match domain_arg {
                Some(raw_domain) => match CanonicalDomain::parse(raw_domain) {
                    Some(cd) => mcp_tool_response(&S2Response::DescribeDomain(
                        engine.describe_domain(cd),
                    )),
                    None => mcp_tool_s2_error(&S2Error::UnknownDomain {
                        requested: raw_domain.to_owned(),
                    }),
                },
                None => mcp_tool_response(&S2Response::DescribeOverview(engine.describe_overview())),
            }
        }
        "ask" => {
            let Some(intent) = args
                .get("intent")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return mcp_tool_error(
                    "missing required `intent` argument for mode=\"ask\"; e.g. {\"mode\":\"ask\",\"intent\":\"gpu vram\"}",
                );
            };
            mcp_tool_response(&S2Response::Ask(engine.ask(intent)))
        }
        other => mcp_tool_error(&format!(
            "unsupported s2_discover mode `{other}`; expected one of: \"help\", \"describe\", \"ask\""
        )),
    }
}

fn call_mcp_s2_exec(
    engine: &S2Engine,
    safety: McpSafetyState,
    caller_ring: TrustRing,
    args: &serde_json::Map<String, Value>,
) -> Value {
    let cmd = args
        .get("cmd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(cmd_str) = cmd {
        let parsed = match parse_command_str(cmd_str) {
            Ok(c) => c,
            Err(err) => return mcp_tool_s2_error(&err),
        };
        if let Err(err) =
            check_command_policy(engine, &parsed, caller_ring, safety.effective_read_only)
        {
            return mcp_tool_s2_error(&err);
        }
        if safety.effective_read_only && command_contains_mutation(&parsed) {
            if safety.read_only_clamp {
                return mcp_tool_error(
                    "mutations are disabled in read-only telemetry mode (use --dry-run to plan). Hint: Append --dry-run to preview the mutation plan without modifying host state, or restart without --read-only.",
                );
            }
            return mcp_tool_error(
                "mutations are paused by the runtime safety lock (use --dry-run to preview). Hint: Unlock the safety lock from localhost (top-bar Lock chip or PUT /api/policy {\"locked\":false}), or append --dry-run to preview.",
            );
        }
        return match execute_command_for_caller(
            engine,
            parsed,
            caller_ring,
            safety.effective_read_only,
        ) {
            Ok(resp) => finish_mcp_exec_response(resp),
            Err(err) => mcp_tool_s2_error(&err),
        };
    }

    let domain_arg = args
        .get("domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(raw_domain) = domain_arg else {
        return mcp_tool_error(
            "s2_exec requires either `cmd` (Shell-Native LINQ string) or `domain` (with optional `point_key` / `wire_query`).",
        );
    };

    let Some(domain) = CanonicalDomain::parse(raw_domain) else {
        return mcp_tool_s2_error(&S2Error::UnknownDomain {
            requested: raw_domain.to_owned(),
        });
    };

    let point_key = args
        .get("point_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let wire_query = match args.get("wire_query") {
        None | Some(Value::Null) => WireQuery::default(),
        Some(val) => match WireQuery::from_json_value(val.clone()) {
            Ok(wq) => wq,
            Err(err) => {
                return mcp_tool_error(&format!(
                    "invalid `wire_query` JSON AST: {err}. Hint: inspect fields via s2_discover(mode=\"describe\", domain=\"{}\") or pass a Shell-Native LINQ string via `cmd`.",
                    domain.name()
                ));
            }
        },
    };

    match engine.execute_wire_query(domain, wire_query, point_key) {
        Ok(resp) => finish_mcp_exec_response(resp),
        Err(err) => mcp_tool_s2_error(&err),
    }
}

fn finish_mcp_exec_response(resp: S2Response) -> Value {
    if let Some(spec) = find_mcp_watch_spec(&resp) {
        return mcp_tool_error(&mcp_watch_guidance_message(spec));
    }
    mcp_tool_response(&resp)
}

fn find_mcp_watch_spec(resp: &S2Response) -> Option<&WatchSpec> {
    match resp {
        S2Response::WatchRequired(spec) => Some(spec),
        S2Response::Batch { results, .. } => results.iter().find_map(find_mcp_watch_spec),
        _ => None,
    }
}

fn mcp_watch_guidance_message(spec: &WatchSpec) -> String {
    let domain = if spec.pipeline.is_some() {
        "pipeline"
    } else if let Some(ref ns) = spec.namespace {
        ns.canonical.as_str()
    } else if spec.spectrum.is_some() {
        "audio.spectrum"
    } else if spec.display.is_some() {
        "display.capture"
    } else {
        spec.domain.name()
    };
    let target = match &spec.point_key {
        Some(k) => format!("{domain} {k}"),
        None => domain.to_owned(),
    };
    format!(
        "streaming `watch` is not supported over synchronous MCP tools/call (request/response). \
         Use CLI `s2 watch {target} ...` for NDJSON streaming, `GET /api/watch/{domain}` (SSE via `s2 serve`), \
         or omit `watch` to run a point-in-time snapshot via `s2_exec(cmd=\"{target}\")`."
    )
}

fn mcp_tool_response(resp: &S2Response) -> Value {
    match serde_json::to_string(resp) {
        Ok(text) => mcp_tool_ok(text),
        Err(err) => mcp_tool_error(&format!("failed to serialize S² response: {err}")),
    }
}

fn mcp_tool_s2_error(err: &S2Error) -> Value {
    let payload = match err {
        S2Error::Parse { message, hint } => json!({
            "error": message,
            "kind": "parse",
            "hint": hint,
        }),
        S2Error::Query {
            domain,
            message,
            hint,
        } => json!({
            "error": format!("query error on `{domain}`: {message}"),
            "kind": "query",
            "domain": domain,
            "hint": hint,
        }),
        S2Error::UnknownDomain { requested } => json!({
            "error": format!("unknown domain `{requested}`"),
            "kind": "unknown_domain",
            "requested": requested,
            "hint": "Call s2_discover(mode=\"describe\") to list all domains and aliases.",
        }),
        S2Error::NotFound { domain, id } => json!({
            "error": format!("entity `{id}` not found in domain `{domain}`"),
            "kind": "not_found",
            "domain": domain,
            "id": id,
            "hint": format!("List entities with s2_exec(cmd=\"{domain}\") or inspect schema via s2_discover(mode=\"describe\", domain=\"{domain}\")."),
        }),
        S2Error::CapabilityUnavailable {
            namespace,
            host,
            reason,
            siblings,
        } => json!({
            "error": format!("capability `{namespace}` is unavailable on `{host}`: {reason}"),
            "kind": "capability_unavailable",
            "namespace": namespace,
            "host": host,
            "reason": reason,
            "siblings": siblings,
            "hint": if siblings.is_empty() {
                "Inspect active capabilities via s2_exec(cmd=\"capabilities\").".to_owned()
            } else {
                format!("Available sibling capabilities: {}", siblings.join(", "))
            },
        }),
        S2Error::PolicyDenied(denial) => json!({
            "error": denial.message,
            "kind": "policy_denied",
            "namespace": denial.namespace,
            "verb": denial.verb,
            "required_ring": denial.required_ring,
            "caller_ring": denial.caller_ring,
            "hint": denial.hint,
        }),
        S2Error::Adapter(msg) => json!({
            "error": msg,
            "kind": "adapter",
        }),
    };
    mcp_tool_error(&payload.to_string())
}

fn mcp_tool_ok(text: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "isError": false
    })
}

fn mcp_tool_error(message: &str) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message
            }
        ],
        "isError": true
    })
}

fn mcp_jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn mcp_jsonrpc_error(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut err = json!({
        "code": code,
        "message": message
    });
    if let Some(d) = data {
        err["data"] = d;
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": err
    })
}

// ============================================================================
// Integration Tests (Real HTTP/1.1 over 127.0.0.1:0 with FixtureAdapter)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use s2_engine::{FixtureAdapter, FixtureFleetProvider};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    struct TestServer {
        addr: SocketAddr,
        handle: tokio::task::JoinHandle<()>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    async fn spawn_server(engine: Arc<S2Engine>, opts: ServeOptions) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router_with_options(engine, opts);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        TestServer { addr, handle }
    }

    async fn spawn_fixture_server() -> TestServer {
        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));
        spawn_server(engine, ServeOptions::default()).await
    }

    async fn spawn_fleet_server(opts: ServeOptions) -> TestServer {
        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(FixtureFleetProvider),
        ));
        spawn_server(engine, opts).await
    }

    struct HttpResponse {
        status: u16,
        headers: BTreeMap<String, String>,
        body: String,
        body_bytes: Vec<u8>,
    }

    fn decode_chunked_bytes(raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = raw;
        while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
            let size_line = std::str::from_utf8(&rest[..pos]).unwrap_or("");
            let hex_len = size_line.split(';').next().unwrap_or("").trim();
            let Ok(len) = usize::from_str_radix(hex_len, 16) else {
                break;
            };
            if len == 0 {
                break;
            }
            let after_size = &rest[pos + 2..];
            if after_size.len() < len {
                out.extend_from_slice(after_size);
                break;
            }
            out.extend_from_slice(&after_size[..len]);
            let trailing = &after_size[len..];
            rest = trailing.strip_prefix(b"\r\n").unwrap_or(trailing);
        }
        out
    }

    async fn http_request(
        addr: SocketAddr,
        method: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> HttpResponse {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        if let Some(b) = body {
            req.push_str(&format!("Content-Length: {}\r\n", b.len()));
        }
        req.push_str("\r\n");
        if let Some(b) = body {
            req.push_str(b);
        }

        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let split_pos = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("valid HTTP response");
        let head = std::str::from_utf8(&buf[..split_pos]).expect("valid UTF-8 HTTP headers");
        let raw_body_bytes = &buf[split_pos + 4..];

        let mut lines = head.split("\r\n");
        let status_line = lines.next().expect("status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .unwrap();

        let mut headers = BTreeMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }

        let is_chunked = headers
            .get("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let body_bytes = if is_chunked {
            decode_chunked_bytes(raw_body_bytes)
        } else {
            raw_body_bytes.to_vec()
        };
        let decoded_body = String::from_utf8_lossy(&body_bytes).into_owned();

        HttpResponse {
            status,
            headers,
            body: decoded_body,
            body_bytes,
        }
    }

    #[tokio::test]
    async fn root_content_negotiation_json_manifest_and_html_console() {
        let srv = spawn_fixture_server().await;

        // 1. Accept: application/json -> Discovery Manifest
        let json_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(json_res.status, 200);
        assert!(
            json_res
                .headers
                .get("content-type")
                .is_some_and(|v| v.contains("application/json"))
        );
        let manifest: Value = serde_json::from_str(&json_res.body).unwrap();
        assert_eq!(manifest["service"], "s2-semantic-substrate");
        assert_eq!(manifest["target"], "this");
        assert_eq!(manifest["mode"], "rw");
        assert_eq!(manifest["adapter"], "fixture/windows-sim");
        assert!(manifest["endpoints"].is_object());
        assert!(manifest["endpoints"]["GET /api/this/card"].is_string());
        assert!(manifest["endpoints"]["GET /api/lan"].is_string());
        assert!(manifest["endpoints"]["GET /api/lan/cards"].is_string());
        assert!(manifest["endpoints"]["POST /api/lan/{target}/exec"].is_string());
        assert!(
            manifest["endpoints"]["GET /api/watch/{domain}"]
                .as_str()
                .unwrap()
                .contains("changes_only=true")
        );
        assert!(manifest["linq_grammar"].as_str().unwrap().contains("where"));
        assert!(manifest["next_step"].as_str().unwrap().contains("/api/watch/{domain}"));

        // 2. Default curl `Accept: */*` -> also Discovery Manifest JSON
        let curl_res = http_request(srv.addr, "GET", "/", &[("Accept", "*/*")], None).await;
        assert_eq!(curl_res.status, 200);
        let curl_manifest: Value = serde_json::from_str(&curl_res.body).unwrap();
        assert_eq!(curl_manifest["service"], "s2-semantic-substrate");

        // 3. Browser `Accept: text/html,...` -> Sylin Night Garden HTML Console
        let html_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "text/html,application/xhtml+xml,*/*;q=0.8")],
            None,
        )
        .await;
        assert_eq!(html_res.status, 200);
        assert!(
            html_res
                .headers
                .get("content-type")
                .is_some_and(|v| v.contains("text/html"))
        );
        assert!(html_res.body.contains("<!DOCTYPE html>"));
        assert!(html_res.body.contains("S² — Semantic Substrate Console"));
        assert!(html_res.body.contains("href=\"/ui/styles.css\""));
        assert!(html_res.body.contains("href=\"/ui/kit/kit.css\""));
        assert!(html_res.body.contains("src=\"/ui/kit/settings.js\""));
        assert!(html_res.body.contains("src=\"/ui/app.js\""));
        assert!(html_res.body.contains("src=\"/ui/assets/s2-mascot.png\""));
        assert!(html_res.body.contains("id=\"view-ask\""));
        assert!(html_res.body.contains("data-view=\"ask\""));
        assert!(html_res.body.contains("_s2._tcp.local."));
        assert!(html_res.body.contains("/api/watch/"));
        assert!(html_res.body.contains("data-cmd=\"card\""));
        assert!(html_res.body.contains("data-cmd=\"lan cards\""));
        assert!(html_res.body.contains("data-cmd=\"lan cards where dram_mb lt 8192 count\""));
        assert!(html_res.body.contains("data-cmd=\"lan/all doctor\""));
        assert!(html_res.body.contains("data-cmd=\"devices where bus.bottlenecked\""));
        assert!(
            html_res
                .body
                .contains("data-cmd=\"devices having exports where domain=storage\"")
        );
        assert!(
            html_res
                .body
                .contains("data-cmd=\"services where status=up and exposure=wildcard\"")
        );
        assert!(
            html_res
                .body
                .contains("data-cmd=\"services having dependencies where target=RpcSs\"")
        );
    }

    #[tokio::test]
    async fn ui_static_assets_served_with_expected_content_types() {
        let srv = spawn_fixture_server().await;

        let text_assets = [
            ("/ui/styles.css", "text/css; charset=utf-8", "--argb: 251, 146, 60;"),
            ("/ui/kit/kit.css", "text/css; charset=utf-8", ".density-compact"),
            ("/ui/kit/settings.js", "text/javascript; charset=utf-8", "s2.screen"),
            ("/ui/app.js", "text/javascript; charset=utf-8", "/api/lan/cards"),
        ];

        for (path, expected_ct, needle) in text_assets {
            let res = http_request(srv.addr, "GET", path, &[], None).await;
            assert_eq!(res.status, 200, "expected 200 for {path}");
            assert_eq!(
                res.headers.get("content-type").map(String::as_str),
                Some(expected_ct),
                "unexpected content-type for {path}"
            );
            assert!(
                res.body.contains(needle),
                "expected `{needle}` in asset {path}"
            );
        }

        let png_res = http_request(srv.addr, "GET", "/ui/assets/s2-mascot.png", &[], None).await;
        assert_eq!(png_res.status, 200);
        assert_eq!(
            png_res.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert!(
            png_res.body_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "expected valid PNG magic signature"
        );
        assert_eq!(png_res.body_bytes.len(), MASCOT_PNG.len());
    }

    #[tokio::test]
    async fn help_describe_and_ask_cold_discovery_routes() {
        let srv = spawn_fixture_server().await;

        // GET /api and /api/help
        for path in ["/api", "/api/help"] {
            let res = http_request(srv.addr, "GET", path, &[], None).await;
            assert_eq!(res.status, 200);
            let v: Value = serde_json::from_str(&res.body).unwrap();
            assert_eq!(v["kind"], "help");
            assert_eq!(v["name"], "s2");
            assert!(v["endpoints"].is_object());
        }

        // GET /api/describe
        let ov_res = http_request(srv.addr, "GET", "/api/describe", &[], None).await;
        assert_eq!(ov_res.status, 200);
        let ov: Value = serde_json::from_str(&ov_res.body).unwrap();
        assert_eq!(ov["adapter"], "fixture/windows-sim");
        assert!(ov["domains"].as_array().unwrap().len() >= 9);

        // GET /api/describe/services
        let svc_res = http_request(srv.addr, "GET", "/api/describe/services", &[], None).await;
        assert_eq!(svc_res.status, 200);
        let desc: Value = serde_json::from_str(&svc_res.body).unwrap();
        assert_eq!(desc["domain"], "services");
        assert_eq!(desc["verbs"].as_array().unwrap().len(), 5);
        assert!(desc["json_schema"].is_object());

        // GET /api/describe/nonexistent -> 404 JSON with available_domains
        let missing = http_request(srv.addr, "GET", "/api/describe/nonexistent", &[], None).await;
        assert_eq!(missing.status, 404);
        let err: Value = serde_json::from_str(&missing.body).unwrap();
        assert_eq!(err["kind"], "unknown_domain");
        assert!(
            err["available_domains"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d == "services")
        );

        // GET /api/ask?q=gpu+vram
        let ask_get = http_request(srv.addr, "GET", "/api/ask?q=gpu+vram", &[], None).await;
        assert_eq!(ask_get.status, 200);
        let ask_v: Value = serde_json::from_str(&ask_get.body).unwrap();
        assert_eq!(ask_v["cold_inert"], true);
        assert!(!ask_v["matches"].as_array().unwrap().is_empty());

        // POST /api/ask
        let ask_post = http_request(
            srv.addr,
            "POST",
            "/api/ask",
            &[("Content-Type", "application/json")],
            Some(r#"{"q":"gpu vram"}"#),
        )
        .await;
        assert_eq!(ask_post.status, 200);
        let ask_pv: Value = serde_json::from_str(&ask_post.body).unwrap();
        assert_eq!(ask_pv["cold_inert"], true);
        assert!(!ask_pv["matches"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn this_rollup_doctor_domain_queries_and_point_lookups() {
        let srv = spawn_fixture_server().await;

        // GET /api/this
        let this_res = http_request(srv.addr, "GET", "/api/this", &[], None).await;
        assert_eq!(this_res.status, 200);
        let this_v: Value = serde_json::from_str(&this_res.body).unwrap();
        assert_eq!(this_v["kind"], "host_rollup");
        assert_eq!(this_v["hostname"], "node-zero");
        assert_eq!(this_v["services_up"], 3);

        // GET /api/this/doctor
        let doc_res = http_request(srv.addr, "GET", "/api/this/doctor", &[], None).await;
        assert_eq!(doc_res.status, 200);
        let doc_v: Value = serde_json::from_str(&doc_res.body).unwrap();
        assert_eq!(doc_v["kind"], "doctor");
        assert_eq!(doc_v["health"], "attention");
        assert_eq!(doc_v["coverage"]["state"], "available");
        assert!(doc_v["anomaly_count"].as_u64().unwrap() >= 3);

        // GET /api/this/services?q=where%20status=up
        let q_res = http_request(
            srv.addr,
            "GET",
            "/api/this/services?q=where%20status=up",
            &[],
            None,
        )
        .await;
        assert_eq!(q_res.status, 200);
        let q_v: Value = serde_json::from_str(&q_res.body).unwrap();
        assert_eq!(q_v["kind"], "query_result");
        assert_eq!(q_v["domain"], "services");
        assert_eq!(q_v["count"], 3);

        // Individual ergonomic params: ?where=status=up&orderby=id%20asc&take=1&select=id,category
        let ind_res = http_request(
            srv.addr,
            "GET",
            "/api/this/services?where=status=up&orderby=id%20asc&take=1&select=id,category",
            &[],
            None,
        )
        .await;
        assert_eq!(ind_res.status, 200);
        let ind_v: Value = serde_json::from_str(&ind_res.body).unwrap();
        assert_eq!(ind_v["count"], 1);
        assert_eq!(ind_v["rows"][0]["id"], "Dhcp");
        assert_eq!(ind_v["rows"][0].as_object().unwrap().len(), 2);

        // O(1) point lookup: GET /api/this/services/EventLog
        let pt_res = http_request(srv.addr, "GET", "/api/this/services/EventLog", &[], None).await;
        assert_eq!(pt_res.status, 200);
        let pt_v: Value = serde_json::from_str(&pt_res.body).unwrap();
        assert_eq!(pt_v["kind"], "query_result");
        assert_eq!(pt_v["domain"], "services");
        assert_eq!(pt_v["count"], 1);
        assert_eq!(pt_v["details"], true);
        assert_eq!(pt_v["rows"][0]["id"], "EventLog");

        // Missing point lookup -> 404 JSON
        let nf_res =
            http_request(srv.addr, "GET", "/api/this/services/NoSuchService", &[], None).await;
        assert_eq!(nf_res.status, 404);
        let nf_v: Value = serde_json::from_str(&nf_res.body).unwrap();
        assert_eq!(nf_v["kind"], "not_found");
    }

    #[tokio::test]
    async fn post_exec_supports_shell_linq_wire_query_and_watch_redirect_hint() {
        let srv = spawn_fixture_server().await;

        // 1. Shell-Native LINQ `cmd` string (clean `this`-free default & explicit `this` compat)
        for cmd in [
            "services where status=up orderby id asc take 1",
            "this services where status=up orderby id asc take 1",
        ] {
            let cmd_body = json!({"cmd": cmd}).to_string();
            let cmd_res = http_request(
                srv.addr,
                "POST",
                "/api/exec",
                &[("Content-Type", "application/json")],
                Some(&cmd_body),
            )
            .await;
            assert_eq!(cmd_res.status, 200);
            let cmd_v: Value = serde_json::from_str(&cmd_res.body).unwrap();
            assert_eq!(cmd_v["kind"], "query_result");
            assert_eq!(cmd_v["domain"], "services");
            assert_eq!(cmd_v["count"], 1);
            assert_eq!(cmd_v["rows"][0]["id"], "Dhcp");
        }

        // 2. Direct `linqr_wire::WireQuery` JSON AST
        let wire_body = json!({
            "domain": "devices",
            "point_key": null,
            "wire_query": {
                "filter": { "field": "bus.bottlenecked", "op": "eq", "value": true },
                "select": ["id", "name", "port.connector"]
            }
        })
        .to_string();
        let wire_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&wire_body),
        )
        .await;
        assert_eq!(wire_res.status, 200);
        let wire_v: Value = serde_json::from_str(&wire_res.body).unwrap();
        assert_eq!(wire_v["kind"], "query_result");
        assert_eq!(wire_v["domain"], "devices");
        assert_eq!(wire_v["count"], 2);
        assert_eq!(wire_v["rows"][0]["id"], "usb-ssd-1");
        assert_eq!(wire_v["rows"][1]["id"], "net-0");

        // Showcase relation & exposure queries via POST /api/exec
        let storage_exp_body =
            json!({"cmd": "devices having exports where domain=storage"}).to_string();
        let storage_exp_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&storage_exp_body),
        )
        .await;
        assert_eq!(storage_exp_res.status, 200);
        let storage_exp_v: Value = serde_json::from_str(&storage_exp_res.body).unwrap();
        assert_eq!(storage_exp_v["count"], 2);

        let dep_body =
            json!({"cmd": "services having dependencies where target=RpcSs"}).to_string();
        let dep_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&dep_body),
        )
        .await;
        assert_eq!(dep_res.status, 200);
        let dep_v: Value = serde_json::from_str(&dep_res.body).unwrap();
        assert_eq!(dep_v["count"], 2);

        let wildcard_body =
            json!({"cmd": "services where status=up and exposure=wildcard"}).to_string();
        let wildcard_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&wildcard_body),
        )
        .await;
        assert_eq!(wildcard_res.status, 200);
        let wildcard_v: Value = serde_json::from_str(&wildcard_res.body).unwrap();
        assert_eq!(wildcard_v["count"], 1);
        assert_eq!(wildcard_v["rows"][0]["id"], "RpcSs");

        // 3. Watch command on POST /api/exec -> 400 pointing cleanly to /api/watch/{domain}
        let watch_body = json!({"cmd": "watch services take 2 within 3s"}).to_string();
        let watch_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&watch_body),
        )
        .await;
        assert_eq!(watch_res.status, 400);
        let watch_v: Value = serde_json::from_str(&watch_res.body).unwrap();
        assert_eq!(watch_v["kind"], "watch_required");
        assert!(
            watch_v["watch_url"]
                .as_str()
                .unwrap()
                .starts_with("/api/watch/services?")
        );

        // 4. Dry-run service mutation (including blast radius) & `also` concurrent batch via POST /api/exec
        let dry_body = json!({"cmd": "service RpcSs stop --dry-run"}).to_string();
        let dry_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&dry_body),
        )
        .await;
        assert_eq!(dry_res.status, 200);
        let dry_v: Value = serde_json::from_str(&dry_res.body).unwrap();
        assert_eq!(dry_v["kind"], "mutation");
        assert_eq!(dry_v["dry_run"], true);
        assert_eq!(dry_v["blast_radius_count"], 1);
        assert_eq!(dry_v["blast_radius"], json!(["Dhcp"]));

        let also_body = json!({"cmd": "memory also storage"}).to_string();
        let also_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&also_body),
        )
        .await;
        assert_eq!(also_res.status, 200);
        let also_v: Value = serde_json::from_str(&also_res.body).unwrap();
        assert_eq!(also_v["kind"], "batch");
        assert_eq!(also_v["mode"], "concurrent");
        assert_eq!(also_v["results"].as_array().unwrap().len(), 2);

        // 5. Direct POST /api/query/{domain} with WireQuery JSON
        let q_body = json!({"take": 1, "select": ["id"]}).to_string();
        let pq_res = http_request(
            srv.addr,
            "POST",
            "/api/query/memory",
            &[("Content-Type", "application/json")],
            Some(&q_body),
        )
        .await;
        assert_eq!(pq_res.status, 200);
        let pq_v: Value = serde_json::from_str(&pq_res.body).unwrap();
        assert_eq!(pq_v["kind"], "query_result");
        assert_eq!(pq_v["domain"], "memory");
        assert_eq!(pq_v["count"], 1);

        // 6. Malformed JSON returns structured 400 JSON error (not plain text)
        let bad_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some("{not-json"),
        )
        .await;
        assert_eq!(bad_res.status, 400);
        let bad_v: Value = serde_json::from_str(&bad_res.body).unwrap();
        assert_eq!(bad_v["kind"], "parse");
        assert!(bad_v["hint"].is_string());
    }

    #[tokio::test]
    async fn sse_watch_streams_valid_json_frames() {
        let srv = spawn_fixture_server().await;

        let res = http_request(
            srv.addr,
            "GET",
            "/api/watch/services?q=where%20status=up&take=2&within=3s&every=100ms",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;

        assert_eq!(res.status, 200);
        assert!(
            res.headers
                .get("content-type")
                .is_some_and(|v| v.contains("text/event-stream"))
        );

        let mut data_frames: Vec<Value> = Vec::new();
        let mut event_kinds: Vec<String> = Vec::new();
        for line in res.body.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                event_kinds.push(ev.trim().to_owned());
            } else if let Some(payload) = line.strip_prefix("data:") {
                let parsed: Value = serde_json::from_str(payload.trim())
                    .expect("SSE data line must be valid JSON");
                data_frames.push(parsed);
            }
        }

        assert_eq!(
            data_frames.len(),
            3,
            "expected 2 SSE data frames + trailing done event, body:\n{}",
            res.body
        );
        assert_eq!(event_kinds, vec!["snapshot", "snapshot", "done"]);
        assert_eq!(data_frames[0]["domain"], "services");
        assert_eq!(data_frames[0]["seq"], 1);
        assert_eq!(data_frames[1]["seq"], 2);
        assert_eq!(data_frames[0]["row"]["status"], "up");
        assert_eq!(data_frames[2]["reason"], "complete");

        // `changes_only=true` suppresses initial snapshot rows
        let changes_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/services?changes_only=true&within=80ms&every=25ms",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(changes_res.status, 200);
        assert!(
            !changes_res.body.contains("event: snapshot"),
            "expected no snapshot events with changes_only=true, got:\n{}",
            changes_res.body
        );

        // Non-watchable domain (`this`) returns structured 400 JSON error
        let bad_watch = http_request(srv.addr, "GET", "/api/watch/this", &[], None).await;
        assert_eq!(bad_watch.status, 400);
        let bw_v: Value = serde_json::from_str(&bad_watch.body).unwrap();
        assert_eq!(bw_v["kind"], "query");
    }

    #[tokio::test]
    async fn this_card_returns_valid_machine_card() {
        let srv = spawn_fixture_server().await;

        let res = http_request(srv.addr, "GET", "/api/this/card", &[], None).await;
        assert_eq!(res.status, 200);
        let card: Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(card["kind"], "card");
        assert_eq!(card["id"], "node-zero");
        assert_eq!(card["os"], "windows");
        assert_eq!(card["arch"], "x86_64");
        assert!(card["cpu_cores"].as_u64().unwrap() > 0);
        assert!(card["dram_mb"].as_u64().unwrap() > 0);
        assert!(card["vram_mb"].as_u64().unwrap() > 0);
        assert!(card["storage_gb"].as_u64().unwrap() > 0);
        assert!(card["health"].is_string());
    }

    #[tokio::test]
    async fn lan_cards_queries_and_fleet_exec_capability_pruning() {
        let srv = spawn_fleet_server(ServeOptions::default()).await;

        // GET /api/lan returns all 3 fixture peers
        let all_res = http_request(srv.addr, "GET", "/api/lan", &[], None).await;
        assert_eq!(all_res.status, 200);
        let all_v: Value = serde_json::from_str(&all_res.body).unwrap();
        assert_eq!(all_v["kind"], "query_result");
        assert_eq!(all_v["domain"], "lan");
        assert_eq!(all_v["count"], 3);

        // GET /api/lan/cards?q=where%20dram_mb%20lt%208192 returns stone-topaz-butte
        let filt_res = http_request(
            srv.addr,
            "GET",
            "/api/lan/cards?q=where%20dram_mb%20lt%208192",
            &[],
            None,
        )
        .await;
        assert_eq!(filt_res.status, 200);
        let filt_v: Value = serde_json::from_str(&filt_res.body).unwrap();
        assert_eq!(filt_v["kind"], "query_result");
        assert_eq!(filt_v["domain"], "lan");
        assert_eq!(filt_v["count"], 1);
        assert_eq!(filt_v["rows"][0]["id"], "stone-topaz-butte");

        // Ergonomic params: ?where=dram_mb%20lt%208192&count=true
        let cnt_res = http_request(
            srv.addr,
            "GET",
            "/api/lan/cards?where=dram_mb%20lt%208192&count=true",
            &[],
            None,
        )
        .await;
        assert_eq!(cnt_res.status, 200);
        let cnt_v: Value = serde_json::from_str(&cnt_res.body).unwrap();
        assert_eq!(cnt_v["kind"], "scalar_count");
        assert_eq!(cnt_v["domain"], "lan");
        assert_eq!(cnt_v["count"], 1);

        // POST /api/lan/all/exec with capability-pruned VRAM query
        let fleet_body = json!({"cmd": "memory where medium=vram"}).to_string();
        let fleet_res = http_request(
            srv.addr,
            "POST",
            "/api/lan/all/exec",
            &[("Content-Type", "application/json")],
            Some(&fleet_body),
        )
        .await;
        assert_eq!(fleet_res.status, 200);
        let fleet_v: Value = serde_json::from_str(&fleet_res.body).unwrap();
        assert_eq!(fleet_v["kind"], "fleet_result");
        assert_eq!(fleet_v["target"], "all");
        let queried: Vec<&str> = fleet_v["queried_hosts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let skipped: Vec<&str> = fleet_v["skipped_hosts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(queried.contains(&"leo-desktop-01"));
        assert!(queried.contains(&"test-01"));
        assert_eq!(skipped, vec!["stone-topaz-butte"]);
        assert_eq!(fleet_v["failures"].as_array().unwrap().len(), 0);
        assert_eq!(fleet_v["results"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn read_only_mode_blocks_mutations_but_allows_dry_run_and_telemetry() {
        let srv = spawn_fleet_server(ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        }).await;

        // Discovery manifest advertises mode: "ro"
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert_eq!(manifest["mode"], "ro");

        // Non-dry-run service mutation -> 403 Forbidden
        let mut_body = json!({"cmd": "service Spooler restart"}).to_string();
        let mut_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&mut_body),
        )
        .await;
        assert_eq!(mut_res.status, 403);
        let mut_v: Value = serde_json::from_str(&mut_res.body).unwrap();
        assert_eq!(mut_v["kind"], "read_only");
        assert_eq!(
            mut_v["error"],
            "mutations are disabled in read-only telemetry mode (use --dry-run to plan)"
        );

        // Batched mutation -> 403 Forbidden
        let batch_body = json!({"cmd": "card then service Spooler restart"}).to_string();
        let batch_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&batch_body),
        )
        .await;
        assert_eq!(batch_res.status, 403);
        let batch_v: Value = serde_json::from_str(&batch_res.body).unwrap();
        assert_eq!(batch_v["kind"], "read_only");

        // Fleet mutation -> 403 Forbidden
        let lan_mut_body = json!({"cmd": "service Spooler restart"}).to_string();
        let lan_mut_res = http_request(
            srv.addr,
            "POST",
            "/api/lan/test-01/exec",
            &[("Content-Type", "application/json")],
            Some(&lan_mut_body),
        )
        .await;
        assert_eq!(lan_mut_res.status, 403);
        let lan_mut_v: Value = serde_json::from_str(&lan_mut_res.body).unwrap();
        assert_eq!(lan_mut_v["kind"], "read_only");

        // Dry-run mutation plan -> 200 OK
        let dry_body = json!({"cmd": "service Spooler restart --dry-run"}).to_string();
        let dry_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&dry_body),
        )
        .await;
        assert_eq!(dry_res.status, 200);
        let dry_v: Value = serde_json::from_str(&dry_res.body).unwrap();
        assert_eq!(dry_v["kind"], "mutation");
        assert_eq!(dry_v["dry_run"], true);

        // Read/card/snapshot/lan commands remain allowed in read-only mode
        for cmd in ["card", "this card", "snapshot", "lan cards", "lan/all doctor"] {
            let body = json!({"cmd": cmd}).to_string();
            let res = http_request(
                srv.addr,
                "POST",
                "/api/exec",
                &[("Content-Type", "application/json")],
                Some(&body),
            )
            .await;
            assert_eq!(res.status, 200, "expected `{cmd}` to succeed in read-only mode");
        }
    }

    #[tokio::test]
    async fn koi_and_explain_endpoints_return_expected_payloads() {
        let srv = spawn_fleet_server(ServeOptions::default()).await;

        // Root manifest advertises the new endpoints
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"]["GET /api/koi"].is_string());
        assert!(manifest["endpoints"]["GET /api/explain/{target}"].is_string());
        assert!(manifest["endpoints"]["POST /mcp"].is_string());

        // GET /api/koi returns valid JSON with a boolean `connected` field
        let koi_res = http_request(srv.addr, "GET", "/api/koi", &[], None).await;
        assert_eq!(koi_res.status, 200);
        let koi_v: Value = serde_json::from_str(&koi_res.body).unwrap();
        assert!(
            koi_v["connected"].is_boolean(),
            "expected boolean `connected` in /api/koi, got: {koi_v}"
        );

        // GET /api/explain/RpcSs returns kind == "explain" with vertical steps
        let exp_res = http_request(srv.addr, "GET", "/api/explain/RpcSs", &[], None).await;
        assert_eq!(exp_res.status, 200);
        let exp_v: Value = serde_json::from_str(&exp_res.body).unwrap();
        assert_eq!(exp_v["kind"], "explain");
        assert_eq!(exp_v["target"], "RpcSs");
        let steps = exp_v["steps"].as_array().expect("explain steps array");
        assert!(!steps.is_empty(), "expected non-empty explain steps");
        assert!(
            steps.iter().any(|s| s["axis"] == "vertical"),
            "expected at least one vertical step in /api/explain/RpcSs, got: {exp_v}"
        );
    }

    #[tokio::test]
    async fn streamable_http_mcp_handles_handshake_tools_and_read_only_enforcement() {
        let srv = spawn_fleet_server(ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        }).await;

        async fn post_mcp(addr: SocketAddr, payload: &str) -> HttpResponse {
            http_request(
                addr,
                "POST",
                "/mcp",
                &[("Content-Type", "application/json")],
                Some(payload),
            )
            .await
        }

        // 1. initialize
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "http-test", "version": "0.1.0" }
            }
        })
        .to_string();
        let init_res = post_mcp(srv.addr, &init_req).await;
        assert_eq!(init_res.status, 200);
        let init_v: Value = serde_json::from_str(&init_res.body).unwrap();
        assert_eq!(init_v["jsonrpc"], "2.0");
        assert_eq!(init_v["id"], 1);
        assert_eq!(init_v["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init_v["result"]["serverInfo"]["name"], "s2-semantic-substrate");

        // 2. notifications/initialized -> 202 Accepted
        let notif_res = post_mcp(
            srv.addr,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        )
        .await;
        assert_eq!(notif_res.status, 202);

        // 3. ping
        let ping_res = post_mcp(
            srv.addr,
            r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#,
        )
        .await;
        assert_eq!(ping_res.status, 200);
        let ping_v: Value = serde_json::from_str(&ping_res.body).unwrap();
        assert_eq!(ping_v["id"], "p1");
        assert_eq!(ping_v["result"], json!({}));

        // 4. tools/list -> strictly 2 tools: s2_discover, s2_exec
        let list_res = post_mcp(
            srv.addr,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        )
        .await;
        assert_eq!(list_res.status, 200);
        let list_v: Value = serde_json::from_str(&list_res.body).unwrap();
        let tools = list_v["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "s2_discover");
        assert_eq!(tools[1]["name"], "s2_exec");

        // 5. tools/call s2_discover (ask)
        let disc_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "s2_discover",
                "arguments": { "mode": "ask", "intent": "gpu vram" }
            }
        })
        .to_string();
        let disc_res = post_mcp(srv.addr, &disc_req).await;
        assert_eq!(disc_res.status, 200);
        let disc_v: Value = serde_json::from_str(&disc_res.body).unwrap();
        assert_eq!(disc_v["result"]["isError"], false);
        let disc_payload: Value =
            serde_json::from_str(disc_v["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(disc_payload["kind"], "ask");
        assert_eq!(disc_payload["cold_inert"], true);

        // 6. tools/call s2_exec (read-only query + explain)
        let exec_req = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "s2_exec",
                "arguments": { "cmd": "explain RpcSs" }
            }
        })
        .to_string();
        let exec_res = post_mcp(srv.addr, &exec_req).await;
        assert_eq!(exec_res.status, 200);
        let exec_v: Value = serde_json::from_str(&exec_res.body).unwrap();
        assert_eq!(exec_v["result"]["isError"], false);
        let exec_payload: Value =
            serde_json::from_str(exec_v["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(exec_payload["kind"], "explain");
        assert_eq!(exec_payload["target"], "RpcSs");

        // 7. tools/call s2_exec blocks live mutation in --read-only mode with isError: true
        let mut_req = json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "s2_exec",
                "arguments": { "cmd": "service Spooler restart" }
            }
        })
        .to_string();
        let mut_res = post_mcp(srv.addr, &mut_req).await;
        assert_eq!(mut_res.status, 200);
        let mut_v: Value = serde_json::from_str(&mut_res.body).unwrap();
        assert_eq!(mut_v["result"]["isError"], true);
        let mut_msg = mut_v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            mut_msg.contains("--dry-run"),
            "expected --dry-run guidance in read-only MCP error, got: {mut_msg}"
        );

        // 8. tools/call s2_exec permits --dry-run mutation in --read-only mode
        let dry_req = json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "s2_exec",
                "arguments": { "cmd": "service Spooler restart --dry-run" }
            }
        })
        .to_string();
        let dry_res = post_mcp(srv.addr, &dry_req).await;
        assert_eq!(dry_res.status, 200);
        let dry_v: Value = serde_json::from_str(&dry_res.body).unwrap();
        assert_eq!(dry_v["result"]["isError"], false);
        let dry_payload: Value =
            serde_json::from_str(dry_v["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(dry_payload["kind"], "mutation");
        assert_eq!(dry_payload["dry_run"], true);
    }

    #[tokio::test]
    async fn capabilities_and_namespace_rest_api_work_with_mime_and_read_only() {
        let srv_rw = spawn_fixture_server().await;
        let srv_ro = spawn_server(
            Arc::new(S2Engine::new(Arc::new(FixtureAdapter))),
            ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        },
        )
        .await;

        // 0. Root discovery manifest advertises the namespace endpoints
        let root_res = http_request(
            srv_rw.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"]["GET /api/this/capabilities"].is_string());
        assert!(
            manifest["endpoints"]["GET /api/this/ns/{path}"]
                .as_str()
                .unwrap()
                .contains("secret-scoped")
        );
        assert!(manifest["endpoints"]["PUT /api/this/ns/{path}"].is_string());
        assert!(manifest["endpoints"]["POST /api/this/ns/{path}"].is_string());

        // 1. GET /api/this/capabilities returns Wave-1 descriptors
        let caps_res = http_request(srv_rw.addr, "GET", "/api/this/capabilities", &[], None).await;
        assert_eq!(caps_res.status, 200);
        let caps_v: Value = serde_json::from_str(&caps_res.body).unwrap();
        assert_eq!(caps_v["kind"], "query_result");
        assert_eq!(caps_v["domain"], "capabilities");
        let cap_names: Vec<&str> = caps_v["rows"]
            .as_array()
            .expect("capabilities rows")
            .iter()
            .filter_map(|r| r["namespace"].as_str())
            .collect();
        for expected in [
            "system.audio.volume",
            "system.appearance.theme",
            "system.clock.sync",
            "system.clipboard.mime",
        ] {
            assert!(
                cap_names.contains(&expected),
                "expected `{expected}` in /api/this/capabilities, got: {cap_names:?}"
            );
        }

        // Filtered capabilities query via ?q=
        let caps_filt = http_request(
            srv_rw.addr,
            "GET",
            "/api/this/capabilities?q=where%20access=exec%20select%20namespace",
            &[],
            None,
        )
        .await;
        assert_eq!(caps_filt.status, 200);
        let caps_filt_v: Value = serde_json::from_str(&caps_filt.body).unwrap();
        assert!(caps_filt_v["count"].as_u64().unwrap() >= 2);

        // 2. GET /api/this/ns/audio.volume returns NamespaceRead (moniker expansion)
        let vol_res =
            http_request(srv_rw.addr, "GET", "/api/this/ns/audio.volume", &[], None).await;
        assert_eq!(vol_res.status, 200);
        assert!(vol_res.body.contains("\"kind\":\"namespace_read\""));
        let vol_v: Value = serde_json::from_str(&vol_res.body).unwrap();
        assert_eq!(vol_v["namespace"], "system.audio.volume");
        assert_eq!(vol_v["value"]["type"], "float");
        assert_eq!(vol_v["value"]["value"], 0.72);

        // 3. GET /api/this/ns/audio.devices.playback?q=select%20id,name returns filtered QueryResult
        let devs_res = http_request(
            srv_rw.addr,
            "GET",
            "/api/this/ns/audio.devices.playback?q=select%20id,name",
            &[],
            None,
        )
        .await;
        assert_eq!(devs_res.status, 200);
        let devs_v: Value = serde_json::from_str(&devs_res.body).unwrap();
        assert_eq!(devs_v["kind"], "query_result");
        assert_eq!(devs_v["domain"], "system.audio.devices.playback");
        let rows = devs_v["rows"].as_array().expect("playback rows");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].as_object().unwrap().len(), 2);
        assert!(rows[0]["id"].is_string());
        assert!(rows[0]["name"].is_string());

        // 4. GET /api/this/ns/clipboard with Accept: text/plain returns raw bytes with Content-Type: text/plain...
        let clip_raw = http_request(
            srv_rw.addr,
            "GET",
            "/api/this/ns/clipboard",
            &[("Accept", "text/plain")],
            None,
        )
        .await;
        assert_eq!(clip_raw.status, 200);
        assert!(
            clip_raw
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.starts_with("text/plain")),
            "expected text/plain Content-Type, got: {:?}",
            clip_raw.headers
        );
        assert_eq!(clip_raw.body, "S2 Semantic Substrate clipboard fixture");

        // GET /api/this/ns/clipboard with Accept: image/png returns raw PNG magic bytes
        let clip_png = http_request(
            srv_rw.addr,
            "GET",
            "/api/this/ns/clipboard",
            &[("Accept", "image/png")],
            None,
        )
        .await;
        assert_eq!(clip_png.status, 200);
        assert_eq!(
            clip_png.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert!(clip_png.body_bytes.starts_with(&[0x89, b'P', b'N', b'G']));

        // GET /api/this/ns/clipboard with Accept: */* returns JSON NamespaceRead
        let clip_json = http_request(
            srv_rw.addr,
            "GET",
            "/api/this/ns/clipboard",
            &[("Accept", "*/*")],
            None,
        )
        .await;
        assert_eq!(clip_json.status, 200);
        assert!(clip_json.body.contains("\"kind\":\"namespace_read\""));
        let clip_json_v: Value = serde_json::from_str(&clip_json.body).unwrap();
        assert_eq!(clip_json_v["namespace"], "system.clipboard");
        assert_eq!(clip_json_v["value"]["type"], "blob");

        // 5. PUT /api/this/ns/clipboard with Content-Type: image/jpeg + ?dry_run=true succeeds in --read-only mode
        let fake_jpeg = "\x01\x02fake-jpeg-bytes";
        let put_dry = http_request(
            srv_ro.addr,
            "PUT",
            "/api/this/ns/clipboard?dry_run=true",
            &[("Content-Type", "image/jpeg")],
            Some(fake_jpeg),
        )
        .await;
        assert_eq!(put_dry.status, 200, "body: {}", put_dry.body);
        let put_dry_v: Value = serde_json::from_str(&put_dry.body).unwrap();
        assert_eq!(put_dry_v["kind"], "namespace_receipt");
        assert_eq!(put_dry_v["namespace"], "system.clipboard");
        assert_eq!(put_dry_v["dry_run"], true);
        assert_eq!(put_dry_v["outcome"], "planned_dry_run");
        assert_eq!(put_dry_v["current"]["mime"], "image/jpeg");

        // Live PUT without dry_run in --read-only mode returns 403
        let put_live_ro = http_request(
            srv_ro.addr,
            "PUT",
            "/api/this/ns/clipboard",
            &[("Content-Type", "image/jpeg")],
            Some(fake_jpeg),
        )
        .await;
        assert_eq!(put_live_ro.status, 403);
        let put_ro_v: Value = serde_json::from_str(&put_live_ro.body).unwrap();
        assert_eq!(put_ro_v["kind"], "read_only");

        // Live JSON PUT in rw mode works (incl. slash-keyed item & fit field)
        let put_vol = http_request(
            srv_rw.addr,
            "PUT",
            "/api/this/ns/audio.devices.playback/stereo-mix.volume",
            &[("Content-Type", "application/json")],
            Some(r#"{"value":0.42}"#),
        )
        .await;
        assert_eq!(put_vol.status, 200, "body: {}", put_vol.body);
        let put_vol_v: Value = serde_json::from_str(&put_vol.body).unwrap();
        assert_eq!(put_vol_v["kind"], "namespace_receipt");
        assert_eq!(put_vol_v["outcome"], "applied");
        assert_eq!(put_vol_v["current"], 0.42);

        // 6. POST /api/this/ns/clock.sync with {"args":["ntp.service.org"],"dry_run":true} returns planned_dry_run receipt
        let sync_dry = http_request(
            srv_ro.addr,
            "POST",
            "/api/this/ns/clock.sync",
            &[("Content-Type", "application/json")],
            Some(r#"{"args":["ntp.service.org"],"dry_run":true}"#),
        )
        .await;
        assert_eq!(sync_dry.status, 200, "body: {}", sync_dry.body);
        let sync_v: Value = serde_json::from_str(&sync_dry.body).unwrap();
        assert_eq!(sync_v["kind"], "namespace_receipt");
        assert_eq!(sync_v["namespace"], "system.clock.sync");
        assert_eq!(sync_v["verb"], "run");
        assert_eq!(sync_v["dry_run"], true);
        assert_eq!(sync_v["outcome"], "planned_dry_run");

        // Live POST without dry_run in --read-only mode returns 403
        let sync_live_ro = http_request(
            srv_ro.addr,
            "POST",
            "/api/this/ns/clock.sync",
            &[("Content-Type", "application/json")],
            Some(r#"{"args":["ntp.service.org"]}"#),
        )
        .await;
        assert_eq!(sync_live_ro.status, 403);
        let sync_ro_v: Value = serde_json::from_str(&sync_live_ro.body).unwrap();
        assert_eq!(sync_ro_v["kind"], "read_only");
    }

    #[test]
    fn classify_caller_ring_handles_local_mesh_lan_and_anti_spoofing() {
        let disconnected = KoiSpaceSummary::default();
        let empty = HeaderMap::new();

        // None peer without proxy headers -> Local (tower::ServiceExt::oneshot compatibility)
        assert_eq!(
            classify_caller_ring(None, &empty, &disconnected),
            TrustRing::Local
        );
        // Loopback peer without proxy headers -> Local
        assert_eq!(
            classify_caller_ring(Some("127.0.0.1".parse().unwrap()), &empty, &disconnected),
            TrustRing::Local
        );

        // Loopback peer with X-Forwarded-For LAN IP on standalone host -> Lan
        let mut xff_lan = HeaderMap::new();
        xff_lan.insert("x-forwarded-for", "192.168.1.250, 127.0.0.1".parse().unwrap());
        assert_eq!(
            classify_caller_ring(Some("127.0.0.1".parse().unwrap()), &xff_lan, &disconnected),
            TrustRing::Lan
        );

        // Connected Koi space with known peer address -> Mesh
        let mut connected_koi = KoiSpaceSummary {
            connected: true,
            suffix: "sylin.koi".into(),
            ..KoiSpaceSummary::default()
        };
        connected_koi.uninstrumented_machines.push(s2_spec::KoiPeerStub {
            name: "peer-a".into(),
            address: "192.168.1.50".into(),
            koi_url: "https://peer-a.sylin.koi".into(),
        });

        let mut xff_peer = HeaderMap::new();
        xff_peer.insert("x-forwarded-for", "192.168.1.50".parse().unwrap());
        assert_eq!(
            classify_caller_ring(Some("127.0.0.1".parse().unwrap()), &xff_peer, &connected_koi),
            TrustRing::Mesh
        );

        // Connected Koi HTTPS reverse proxy over loopback with matching `.suffix` Host -> Mesh
        let mut koi_proxy = HeaderMap::new();
        koi_proxy.insert("x-forwarded-for", "10.0.0.44".parse().unwrap());
        koi_proxy.insert("x-forwarded-proto", "https".parse().unwrap());
        koi_proxy.insert(header::HOST, "s2.node-zero.sylin.koi".parse().unwrap());
        assert_eq!(
            classify_caller_ring(Some("127.0.0.1".parse().unwrap()), &koi_proxy, &connected_koi),
            TrustRing::Mesh
        );

        // Direct non-loopback LAN peer cannot spoof X-Forwarded-For: 127.0.0.1 or Koi HTTPS headers
        let mut spoofed = HeaderMap::new();
        spoofed.insert("x-forwarded-for", "127.0.0.1".parse().unwrap());
        spoofed.insert("x-forwarded-proto", "https".parse().unwrap());
        spoofed.insert(header::HOST, "s2.node-zero.sylin.koi".parse().unwrap());
        assert_eq!(
            classify_caller_ring(
                Some("192.168.1.250".parse().unwrap()),
                &spoofed,
                &connected_koi
            ),
            TrustRing::Lan
        );
    }

    fn parse_sse_frames(body: &str) -> Vec<(String, Value)> {
        let mut frames = Vec::new();
        let mut current_event = String::new();
        for line in body.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                current_event = ev.trim().to_owned();
            } else if let Some(payload) = line.strip_prefix("data:") {
                let parsed: Value = serde_json::from_str(payload.trim())
                    .expect("SSE data line must be valid JSON");
                frames.push((current_event.clone(), parsed));
            }
        }
        frames
    }

    #[tokio::test]
    async fn policy_api_and_trust_ring_enforcement_work() {
        let srv = spawn_fixture_server().await;
        let lan_headers = [("X-Forwarded-For", "192.168.1.250")];

        // 0. Discovery manifest advertises policy + audio.spectrum endpoints
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"]["GET /api/policy"].is_string());
        assert!(manifest["endpoints"]["PUT /api/policy"].is_string());
        assert!(manifest["endpoints"]["GET /api/watch/audio.spectrum"].is_string());

        // 1. GET /api/policy returns default `trusted_mesh` posture & built-in privacy overrides
        let pol_res = http_request(srv.addr, "GET", "/api/policy", &[], None).await;
        assert_eq!(pol_res.status, 200);
        let pol_v: Value = serde_json::from_str(&pol_res.body).unwrap();
        assert_eq!(pol_v["policy"]["posture"], "trusted_mesh");
        assert_eq!(pol_v["read_only_clamp"], false);
        assert_eq!(pol_v["caller_ring"], "local");
        assert_eq!(
            pol_v["policy"]["overrides"]["system.audio.spectrum"]["stream"],
            "mesh"
        );
        assert_eq!(
            pol_v["policy"]["overrides"]["system.audio.devices.recording"]["stream"],
            "local"
        );
        assert_eq!(
            pol_v["policy"]["overrides"]["system.clipboard"]["read"],
            "local"
        );

        // 2. Simulated Lan caller is denied (403 policy_denied) on clipboard, recording tap,
        //    audio.spectrum, POST /api/exec get clipboard, POST /mcp get clipboard, and PUT /api/policy
        let lan_clip = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/clipboard",
            &lan_headers,
            None,
        )
        .await;
        assert_eq!(lan_clip.status, 403, "body: {}", lan_clip.body);
        let lan_clip_v: Value = serde_json::from_str(&lan_clip.body).unwrap();
        assert_eq!(lan_clip_v["kind"], "policy_denied");
        assert_eq!(lan_clip_v["namespace"], "system.clipboard");
        assert_eq!(lan_clip_v["verb"], "read");
        assert_eq!(lan_clip_v["required_ring"], "local");
        assert_eq!(lan_clip_v["caller_ring"], "lan");

        let lan_rec = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio.devices.recording/mic-1.spectrum?take=1&within=1s",
            &lan_headers,
            None,
        )
        .await;
        assert_eq!(lan_rec.status, 403, "body: {}", lan_rec.body);
        let lan_rec_v: Value = serde_json::from_str(&lan_rec.body).unwrap();
        assert_eq!(lan_rec_v["kind"], "policy_denied");
        assert_eq!(lan_rec_v["verb"], "stream");
        assert_eq!(lan_rec_v["required_ring"], "local");
        assert_eq!(lan_rec_v["caller_ring"], "lan");

        let lan_spec_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio.spectrum?bins=8&layout=mono&every=20ms&take=2",
            &lan_headers,
            None,
        )
        .await;
        assert_eq!(lan_spec_denied.status, 403, "body: {}", lan_spec_denied.body);
        let lan_spec_v: Value = serde_json::from_str(&lan_spec_denied.body).unwrap();
        assert_eq!(lan_spec_v["kind"], "policy_denied");
        assert_eq!(lan_spec_v["namespace"], "system.audio.spectrum");
        assert_eq!(lan_spec_v["verb"], "stream");
        assert_eq!(lan_spec_v["required_ring"], "mesh");
        assert_eq!(lan_spec_v["caller_ring"], "lan");

        let lan_exec_denied = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            Some(r#"{"cmd":"get clipboard"}"#),
        )
        .await;
        assert_eq!(lan_exec_denied.status, 403);
        let lan_exec_v: Value = serde_json::from_str(&lan_exec_denied.body).unwrap();
        assert_eq!(lan_exec_v["kind"], "policy_denied");

        let lan_mcp_denied = http_request(
            srv.addr,
            "POST",
            "/mcp",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            Some(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 99,
                    "method": "tools/call",
                    "params": {
                        "name": "s2_exec",
                        "arguments": { "cmd": "get clipboard" }
                    }
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(lan_mcp_denied.status, 200);
        let lan_mcp_v: Value = serde_json::from_str(&lan_mcp_denied.body).unwrap();
        assert_eq!(lan_mcp_v["result"]["isError"], true);
        let mcp_err_text = lan_mcp_v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            mcp_err_text.contains("policy_denied"),
            "expected policy_denied in MCP error, got: {mcp_err_text}"
        );

        let lan_put_policy = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            Some(r#"{"namespace":"system.audio.spectrum","stream":"lan"}"#),
        )
        .await;
        assert_eq!(lan_put_policy.status, 403, "body: {}", lan_put_policy.body);
        let lan_put_v: Value = serde_json::from_str(&lan_put_policy.body).unwrap();
        assert_eq!(lan_put_v["kind"], "policy_denied");
        assert_eq!(lan_put_v["required_ring"], "local");
        assert_eq!(lan_put_v["caller_ring"], "lan");

        // 3. Local caller updates `system.audio.spectrum` `stream: "lan"` -> Lan caller is now allowed!
        let local_put = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"namespace":"system.audio.spectrum","stream":"lan"}"#),
        )
        .await;
        assert_eq!(local_put.status, 200, "body: {}", local_put.body);
        let local_put_v: Value = serde_json::from_str(&local_put.body).unwrap();
        assert_eq!(
            local_put_v["policy"]["overrides"]["system.audio.spectrum"]["stream"],
            "lan"
        );

        let lan_spec_ok = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio.spectrum?bins=8&layout=mono&every=20ms&take=2&within=3s",
            &[
                ("Accept", "text/event-stream"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            None,
        )
        .await;
        assert_eq!(lan_spec_ok.status, 200, "body: {}", lan_spec_ok.body);
        assert_eq!(
            lan_spec_ok.headers.get("cache-control").map(String::as_str),
            Some("no-cache")
        );
        assert_eq!(
            lan_spec_ok
                .headers
                .get("x-accel-buffering")
                .map(String::as_str),
            Some("no")
        );
        let mono_frames = parse_sse_frames(&lan_spec_ok.body);
        let mono_data: Vec<&Value> = mono_frames
            .iter()
            .filter(|(ev, _)| ev != "done")
            .map(|(_, v)| v)
            .collect();
        assert_eq!(
            mono_data.len(),
            2,
            "expected 2 mono spectrum frames, body:\n{}",
            lan_spec_ok.body
        );
        for frame in &mono_data {
            assert_eq!(frame["domain"], "system.audio.spectrum");
            assert_eq!(frame["row"]["bins"], 8);
            assert_eq!(frame["row"]["layout"], "mono");
            assert_eq!(frame["row"]["bands"].as_array().unwrap().len(), 8);
        }

        // 4. Stereo spectrum stream with bins=3 emits left & right channel arrays of len 3
        let stereo_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio.spectrum?bins=3&layout=stereo&every=20ms&take=2&within=3s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(stereo_res.status, 200, "body: {}", stereo_res.body);
        let stereo_frames = parse_sse_frames(&stereo_res.body);
        let stereo_data: Vec<&Value> = stereo_frames
            .iter()
            .filter(|(ev, _)| ev != "done")
            .map(|(_, v)| v)
            .collect();
        assert_eq!(
            stereo_data.len(),
            2,
            "expected 2 stereo spectrum frames, body:\n{}",
            stereo_res.body
        );
        for frame in &stereo_data {
            assert_eq!(frame["row"]["bins"], 3);
            assert_eq!(frame["row"]["layout"], "stereo");
            assert_eq!(frame["row"]["bands"].as_array().unwrap().len(), 3);
            assert_eq!(
                frame["row"]["channels"]["left"].as_array().unwrap().len(),
                3
            );
            assert_eq!(
                frame["row"]["channels"]["right"].as_array().unwrap().len(),
                3
            );
        }

        // 5. In `--read-only` mode, Local caller can still adjust policy posture/overrides,
        //    while live Write/Run remains clamped to 403!
        let srv_ro = spawn_server(
            Arc::new(S2Engine::new(Arc::new(FixtureAdapter))),
            ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        },
        )
        .await;
        let ro_put_pol = http_request(
            srv_ro.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"posture":"open_lan_read"}"#),
        )
        .await;
        assert_eq!(ro_put_pol.status, 200, "body: {}", ro_put_pol.body);
        let ro_pol_v: Value = serde_json::from_str(&ro_put_pol.body).unwrap();
        assert_eq!(ro_pol_v["policy"]["posture"], "open_lan_read");
        assert_eq!(ro_pol_v["read_only_clamp"], true);

        let ro_write_clamped = http_request(
            srv_ro.addr,
            "PUT",
            "/api/this/ns/audio.volume",
            &[("Content-Type", "application/json")],
            Some(r#"{"value":0.5}"#),
        )
        .await;
        assert_eq!(ro_write_clamped.status, 403);
    }

    fn parse_png_ihdr(bytes: &[u8]) -> (u32, u32, u8) {
        const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        assert!(
            bytes.len() >= 33,
            "PNG payload too short ({} bytes)",
            bytes.len()
        );
        assert_eq!(
            &bytes[..8],
            &PNG_SIG,
            "expected valid 8-byte PNG signature"
        );
        assert_eq!(&bytes[12..16], b"IHDR", "expected IHDR chunk at offset 12");
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let color_type = bytes[25];
        (width, height, color_type)
    }

    #[tokio::test]
    async fn display_http_images_json_and_per_monitor_endpoints_work() {
        let srv = spawn_fixture_server().await;

        // 0. Root manifest advertises all display endpoints
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"]["GET /api/this/ns/display.monitors"].is_string());
        assert!(manifest["endpoints"]["GET /api/this/ns/display.preview"].is_string());
        assert!(
            manifest["endpoints"]["GET /api/this/ns/display.capture?width=320&mode=rgb|gray"]
                .is_string()
        );
        assert!(
            manifest["endpoints"]
                ["GET /api/watch/display.capture?width=256&mode=rgb|gray&every=500ms&q=..."]
                .is_string()
        );

        // 1. GET /api/this/ns/display.monitors returns 200 with fixture monitors
        let mons_res =
            http_request(srv.addr, "GET", "/api/this/ns/display.monitors", &[], None).await;
        assert_eq!(mons_res.status, 200, "body: {}", mons_res.body);
        let mons_v: Value = serde_json::from_str(&mons_res.body).unwrap();
        assert_eq!(mons_v["kind"], "query_result");
        assert_eq!(mons_v["domain"], "system.display.monitors");
        let mon_rows = mons_v["rows"].as_array().expect("monitors rows");
        assert_eq!(mon_rows.len(), 2);
        assert_eq!(mon_rows[0]["id"], "mon-1");
        assert_eq!(mon_rows[0]["primary"], true);
        assert_eq!(mon_rows[1]["id"], "mon-2");
        assert_eq!(mon_rows[1]["primary"], false);

        // 2. GET /api/this/ns/display.preview with Accept: image/png returns valid 320px RGB PNG + no-store
        let prev_png = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.preview",
            &[("Accept", "image/png")],
            None,
        )
        .await;
        assert_eq!(prev_png.status, 200);
        assert_eq!(
            prev_png.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert_eq!(
            prev_png.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let (pw, ph, p_color) = parse_png_ihdr(&prev_png.body_bytes);
        assert_eq!(pw, 320);
        assert!(ph > 0);
        assert_eq!(p_color, 2, "expected RGB PNG color type 2");

        // Also verify Accept: image/* and ?format=raw return raw PNG with Cache-Control: no-store
        let prev_wild = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.preview",
            &[("Accept", "image/*")],
            None,
        )
        .await;
        assert_eq!(prev_wild.status, 200);
        assert_eq!(
            prev_wild.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert_eq!(
            prev_wild.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(parse_png_ihdr(&prev_wild.body_bytes).0, 320);

        let prev_raw_fmt = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.preview?format=raw",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(prev_raw_fmt.status, 200);
        assert_eq!(
            prev_raw_fmt.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert_eq!(
            prev_raw_fmt
                .headers
                .get("cache-control")
                .map(String::as_str),
            Some("no-store")
        );
        assert_eq!(parse_png_ihdr(&prev_raw_fmt.body_bytes).0, 320);

        // Default Accept: application/json returns JSON NamespaceReadReport
        let prev_json = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.preview",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(prev_json.status, 200);
        assert!(prev_json.body.contains("\"kind\":\"namespace_read\""));
        let prev_json_v: Value = serde_json::from_str(&prev_json.body).unwrap();
        assert_eq!(prev_json_v["namespace"], "system.display.preview");
        assert_eq!(prev_json_v["value"]["type"], "blob");
        assert_eq!(prev_json_v["value"]["mime"], "image/png");

        // 3. GET /api/this/ns/display.capture?width=256&mode=gray with Accept: image/png -> grayscale PNG (color type 0, width 256)
        let gray_png = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.capture?width=256&mode=gray",
            &[("Accept", "image/png")],
            None,
        )
        .await;
        assert_eq!(gray_png.status, 200);
        assert_eq!(
            gray_png.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert_eq!(
            gray_png.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let (gw, gh, g_color) = parse_png_ihdr(&gray_png.body_bytes);
        assert_eq!(gw, 256);
        assert!(gh > 0);
        assert_eq!(g_color, 0, "expected grayscale PNG color type 0");

        // 4a. Clean per-monitor slash addressing: GET /api/this/ns/screen.capture/mon-2?width=192
        let screen_mon2 = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/screen.capture/mon-2?width=192",
            &[("Accept", "image/png")],
            None,
        )
        .await;
        assert_eq!(screen_mon2.status, 200);
        assert_eq!(
            screen_mon2.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let (sm2w, sm2h, sm2_color) = parse_png_ihdr(&screen_mon2.body_bytes);
        assert_eq!(sm2w, 192);
        assert!(sm2h > 0);
        assert_eq!(sm2_color, 2);

        // 4b. Per-monitor preview: GET /api/this/ns/display.monitors/mon-2.preview with Accept: image/png
        let mon2_png = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.monitors/mon-2.preview",
            &[("Accept", "image/png")],
            None,
        )
        .await;
        assert_eq!(mon2_png.status, 200);
        assert_eq!(
            mon2_png.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert_eq!(
            mon2_png.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let (m2w, m2h, m2_color) = parse_png_ihdr(&mon2_png.body_bytes);
        assert_eq!(m2w, 320);
        assert!(m2h > 0);
        assert_eq!(m2_color, 2);

        // 5. Invalid width / mode return structured 400 Bad Request JSON (`kind: "parse"`)
        for bad_path in [
            "/api/this/ns/display.capture?width=16",
            "/api/this/ns/display.capture?width=9999",
            "/api/this/ns/display.capture?width=abc",
            "/api/this/ns/display.capture?mode=cmyk",
            "/api/watch/display.capture?width=10&take=1",
            "/api/watch/display.capture?mode=hsv&take=1",
        ] {
            let res = http_request(srv.addr, "GET", bad_path, &[], None).await;
            assert_eq!(
                res.status, 400,
                "expected 400 for `{bad_path}`, got {} body: {}",
                res.status, res.body
            );
            let err_v: Value = serde_json::from_str(&res.body).unwrap();
            assert_eq!(err_v["kind"], "parse", "path: {bad_path}, body: {err_v}");
        }
    }

    #[tokio::test]
    async fn display_sse_stream_and_policy_enforcement_work() {
        let srv = spawn_fixture_server().await;
        let lan_headers = [("X-Forwarded-For", "192.168.1.250")];

        // 1. Simulated remote Lan caller gets 403 Forbidden on BOTH display.preview AND watch display.capture
        let lan_prev_denied = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.preview",
            &[
                ("Accept", "image/png"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            None,
        )
        .await;
        assert_eq!(
            lan_prev_denied.status, 403,
            "body: {}",
            lan_prev_denied.body
        );
        let lp_v: Value = serde_json::from_str(&lan_prev_denied.body).unwrap();
        assert_eq!(lp_v["kind"], "policy_denied");
        assert_eq!(lp_v["namespace"], "system.display.preview");
        assert_eq!(lp_v["verb"], "read");
        assert_eq!(lp_v["required_ring"], "local");
        assert_eq!(lp_v["caller_ring"], "lan");

        let lan_watch_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?take=1&every=20ms&within=3s",
            &lan_headers,
            None,
        )
        .await;
        assert_eq!(
            lan_watch_denied.status, 403,
            "body: {}",
            lan_watch_denied.body
        );
        let lw_v: Value = serde_json::from_str(&lan_watch_denied.body).unwrap();
        assert_eq!(lw_v["kind"], "policy_denied");
        assert_eq!(lw_v["namespace"], "system.display.capture");
        assert_eq!(lw_v["verb"], "stream");
        assert_eq!(lw_v["required_ring"], "local");
        assert_eq!(lw_v["caller_ring"], "lan");

        // 2. Local SSE stream: GET /api/watch/display.capture?width=160&mode=gray&every=20ms&take=2
        let sse_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?width=160&mode=gray&every=20ms&take=2&within=3s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(sse_res.status, 200, "body: {}", sse_res.body);
        assert!(
            sse_res
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.contains("text/event-stream"))
        );
        assert_eq!(
            sse_res.headers.get("cache-control").map(String::as_str),
            Some("no-cache")
        );
        let frames = parse_sse_frames(&sse_res.body);
        let event_names: Vec<&str> = frames.iter().map(|(ev, _)| ev.as_str()).collect();
        assert_eq!(
            event_names,
            vec!["snapshot", "changed", "done"],
            "unexpected SSE event sequence, body:\n{}",
            sse_res.body
        );

        for (_, frame) in &frames[..2] {
            assert_eq!(frame["domain"], "system.display.capture");
            let row = &frame["row"];
            assert_eq!(row["width"], 160);
            assert!(row["height"].as_u64().unwrap() > 0);
            assert_eq!(row["mode"], "gray");
            assert_eq!(row["monitor_id"], "mon-1");
            assert!(row["bytes"].as_u64().unwrap() > 33);
            assert!(row["ts_ms"].as_u64().unwrap() > 0);
            assert!(row["motion"].is_number());
            assert!(row["changed_pct"].is_number());
            assert!(row["luma"].is_number());
            assert!(
                row["dominant_color"]
                    .as_str()
                    .is_some_and(|c| c.starts_with('#') && c.len() == 7)
            );
            assert!(
                row["data_b64"]
                    .as_str()
                    .is_some_and(|b64| b64.starts_with("iVBOR")),
                "expected base64 PNG header `iVBOR` in data_b64, got: {}",
                row["data_b64"]
            );
        }
        assert_eq!(frames[2].1["reason"], "complete");

        // 3. Per-monitor SSE via `screen.capture/mon-2`, `display.monitors/mon-2.capture`, and `?monitor=mon-2`, plus `q=select ...`
        let screen_mon2_sse = http_request(
            srv.addr,
            "GET",
            "/api/watch/screen.capture/mon-2?width=128&every=20ms&take=1&within=3s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(screen_mon2_sse.status, 200, "body: {}", screen_mon2_sse.body);
        let screen_mon2_frames = parse_sse_frames(&screen_mon2_sse.body);
        assert_eq!(screen_mon2_frames.len(), 2);
        assert_eq!(screen_mon2_frames[0].1["row"]["monitor_id"], "mon-2");
        assert_eq!(screen_mon2_frames[0].1["row"]["width"], 128);

        let mon2_sse = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.monitors/mon-2.capture?width=128&every=20ms&take=1&within=3s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(mon2_sse.status, 200, "body: {}", mon2_sse.body);
        let mon2_frames = parse_sse_frames(&mon2_sse.body);
        assert_eq!(mon2_frames.len(), 2);
        assert_eq!(mon2_frames[0].1["row"]["monitor_id"], "mon-2");
        assert_eq!(mon2_frames[0].1["row"]["width"], 128);

        let sel_sse = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?monitor=mon-2&every=20ms&take=1&within=3s&q=select%20luma,dominant_color,motion",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(sel_sse.status, 200, "body: {}", sel_sse.body);
        let sel_frames = parse_sse_frames(&sel_sse.body);
        assert_eq!(sel_frames.len(), 2);
        let sel_row = sel_frames[0].1["row"].as_object().expect("projected row");
        assert_eq!(sel_row.len(), 3);
        assert!(sel_row.contains_key("luma"));
        assert!(sel_row.contains_key("dominant_color"));
        assert!(sel_row.contains_key("motion"));
        assert_eq!(sel_frames[0].1["key"], "mon-2");

        // 4. Local operator widens policy via PUT /api/policy -> Lan caller now gets 200 OK on both!
        let widen_preview = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"namespace":"system.display.preview","read":"lan"}"#),
        )
        .await;
        assert_eq!(widen_preview.status, 200, "body: {}", widen_preview.body);

        let widen_stream = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"namespace":"system.display.capture","stream":"lan"}"#),
        )
        .await;
        assert_eq!(widen_stream.status, 200, "body: {}", widen_stream.body);

        let lan_prev_ok = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.preview",
            &[
                ("Accept", "image/png"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            None,
        )
        .await;
        assert_eq!(lan_prev_ok.status, 200);
        assert_eq!(parse_png_ihdr(&lan_prev_ok.body_bytes).0, 320);

        let lan_watch_ok = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?take=1&every=20ms&within=3s",
            &[
                ("Accept", "text/event-stream"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            None,
        )
        .await;
        assert_eq!(lan_watch_ok.status, 200, "body: {}", lan_watch_ok.body);
        let lan_frames = parse_sse_frames(&lan_watch_ok.body);
        assert_eq!(lan_frames.len(), 2);
        assert_eq!(lan_frames[0].0, "snapshot");
        assert_eq!(lan_frames[1].0, "done");
    }

    fn parse_multipart_parts(
        body: &[u8],
        boundary: &str,
    ) -> Vec<(BTreeMap<String, String>, Vec<u8>)> {
        let delim = format!("--{boundary}\r\n");
        let delim_bytes = delim.as_bytes();
        let mut parts = Vec::new();
        let mut pos = 0usize;

        while let Some(rel) = body[pos..]
            .windows(delim_bytes.len())
            .position(|w| w == delim_bytes)
        {
            let head_start = pos + rel + delim_bytes.len();
            let Some(head_rel) = body[head_start..].windows(4).position(|w| w == b"\r\n\r\n")
            else {
                break;
            };
            let head_str = std::str::from_utf8(&body[head_start..head_start + head_rel])
                .expect("UTF-8 multipart part headers");
            let mut hdrs = BTreeMap::new();
            for line in head_str.split("\r\n") {
                if let Some((k, v)) = line.split_once(':') {
                    hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                }
            }
            let payload_start = head_start + head_rel + 4;
            let content_len: usize = hdrs
                .get("content-length")
                .expect("multipart Content-Length header")
                .parse()
                .expect("numeric Content-Length");
            let payload_end = payload_start + content_len;
            assert!(
                payload_end <= body.len(),
                "multipart part truncated: need {payload_end}, have {}",
                body.len()
            );
            let payload = body[payload_start..payload_end].to_vec();
            parts.push((hdrs, payload));
            pos = payload_end;
            if body[pos..].starts_with(b"\r\n") {
                pos += 2;
            }
        }
        parts
    }

    #[tokio::test]
    async fn codec_describe_and_proto_schema_endpoints_work() {
        let srv = spawn_fixture_server().await;

        // 0. Root manifest advertises /api/describe/codec & /api/describe/proto/{entity}
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"]["GET /api/describe/codec"].is_string());
        assert!(manifest["endpoints"]["GET /api/describe/proto/{entity}"].is_string());

        // 1. GET /api/describe/codec -> descriptor (entities, clauses), stats, display_encoders
        let codec_res = http_request(srv.addr, "GET", "/api/describe/codec", &[], None).await;
        assert_eq!(codec_res.status, 200, "body: {}", codec_res.body);
        let codec_v: Value = serde_json::from_str(&codec_res.body).unwrap();
        let entities = codec_v["descriptor"]["entities"]
            .as_array()
            .expect("descriptor.entities array");
        assert!(entities.iter().any(|e| e["name"] == "processes"));
        assert!(entities.iter().any(|e| e["name"] == "services"));
        assert!(entities.iter().any(|e| e["name"] == "display.capture"));
        let clauses = codec_v["descriptor"]["clauses"]
            .as_array()
            .expect("descriptor.clauses array");
        assert!(clauses.iter().any(|c| c["name"] == "as"));
        assert!(clauses.iter().any(|c| c["name"] == "compression"));
        assert!(codec_v["stats"]["capacity"].as_u64().unwrap() > 0);
        let encoders = codec_v["display_encoders"]
            .as_array()
            .expect("display_encoders array");
        assert!(encoders.iter().any(|e| e == "rust/deflate-png"));
        assert!(encoders.iter().any(|e| e == "rust/raw-png"));

        // 2. GET /api/describe/proto/processes -> 200 OK text/x-protobuf; charset=utf-8
        let proto_res =
            http_request(srv.addr, "GET", "/api/describe/proto/processes", &[], None).await;
        assert_eq!(proto_res.status, 200, "body: {}", proto_res.body);
        assert_eq!(
            proto_res.headers.get("content-type").map(String::as_str),
            Some("text/x-protobuf; charset=utf-8")
        );
        assert!(proto_res.body.contains("syntax = \"proto3\";"));
        assert!(proto_res.body.contains("package s2.v1;"));
        assert!(proto_res.body.contains("message ProcessRecord {"));
        assert!(proto_res.body.contains("message ProcessRecordBatch {"));

        // 3. GET /api/describe/proto/nonexistent -> 404 JSON listing registered entities
        let missing =
            http_request(srv.addr, "GET", "/api/describe/proto/nonexistent", &[], None).await;
        assert_eq!(missing.status, 404, "body: {}", missing.body);
        let err_v: Value = serde_json::from_str(&missing.body).unwrap();
        assert_eq!(err_v["kind"], "unknown_entity");
        let avail = err_v["available_entities"]
            .as_array()
            .expect("available_entities list");
        assert!(avail.iter().any(|e| e == "processes"));
        assert!(avail.iter().any(|e| e == "services"));
    }

    #[tokio::test]
    async fn domain_binary_wire_outputs_cbor_and_protobuf_work() {
        let srv = spawn_fixture_server().await;

        // 1. GET /api/this/processes?take=3&as=cbor -> valid RFC 8949 CBOR array of 3 rows
        let cbor_res = http_request(
            srv.addr,
            "GET",
            "/api/this/processes?take=3&as=cbor",
            &[],
            None,
        )
        .await;
        assert_eq!(cbor_res.status, 200, "body: {}", cbor_res.body);
        assert_eq!(
            cbor_res.headers.get("content-type").map(String::as_str),
            Some("application/cbor")
        );
        let (decoded_cbor, consumed) =
            cbor::decode_cbor_value(&cbor_res.body_bytes).expect("valid CBOR payload");
        assert_eq!(consumed, cbor_res.body_bytes.len());
        let rows = decoded_cbor.as_array().expect("CBOR array of process rows");
        assert!(!rows.is_empty() && rows.len() <= 3);
        assert!(rows[0]["name"].is_string());

        // Also test multi-row CBOR batch on services (FixtureAdapter has 4 services)
        let svc_cbor = http_request(
            srv.addr,
            "GET",
            "/api/this/services?take=3&as=cbor",
            &[],
            None,
        )
        .await;
        assert_eq!(svc_cbor.status, 200);
        assert_eq!(
            svc_cbor.headers.get("content-type").map(String::as_str),
            Some("application/cbor")
        );
        let (svc_decoded, svc_consumed) =
            cbor::decode_cbor_value(&svc_cbor.body_bytes).expect("valid services CBOR payload");
        assert_eq!(svc_consumed, svc_cbor.body_bytes.len());
        assert_eq!(svc_decoded.as_array().unwrap().len(), 3);

        // 2. GET /api/this/processes?take=3&as=protobuf -> valid Protobuf v3 ProcessRecordBatch
        let pb_res = http_request(
            srv.addr,
            "GET",
            "/api/this/processes?take=3&as=protobuf",
            &[],
            None,
        )
        .await;
        assert_eq!(pb_res.status, 200);
        assert_eq!(
            pb_res.headers.get("content-type").map(String::as_str),
            Some("application/x-protobuf")
        );
        assert!(!pb_res.body_bytes.is_empty());
        // Count length-delimited field 1 entries (tag 0x0A) in ProcessRecordBatch
        let mut cursor = 0usize;
        let mut pb_count = 0usize;
        while cursor < pb_res.body_bytes.len() {
            assert_eq!(pb_res.body_bytes[cursor], 0x0A, "expected repeated field 1 tag");
            cursor += 1;
            let (msg_len, varint_len) =
                protobuf::decode_varint(&pb_res.body_bytes[cursor..]).expect("row len varint");
            cursor += varint_len;
            let end = cursor + (msg_len as usize);
            assert!(end <= pb_res.body_bytes.len());
            cursor = end;
            pb_count += 1;
        }
        assert_eq!(pb_count, rows.len());

        // Multi-row Protobuf v3 ServiceRecordBatch
        let svc_pb = http_request(
            srv.addr,
            "GET",
            "/api/this/services?take=3&as=protobuf",
            &[],
            None,
        )
        .await;
        assert_eq!(svc_pb.status, 200);
        let mut sc = 0usize;
        let mut svc_pb_count = 0usize;
        while sc < svc_pb.body_bytes.len() {
            assert_eq!(svc_pb.body_bytes[sc], 0x0A);
            sc += 1;
            let (msg_len, vlen) =
                protobuf::decode_varint(&svc_pb.body_bytes[sc..]).expect("svc row varint");
            sc += vlen + (msg_len as usize);
            svc_pb_count += 1;
        }
        assert_eq!(svc_pb_count, 3);

        // 3. Accept: application/x-protobuf header negotiation
        let accept_pb = http_request(
            srv.addr,
            "GET",
            "/api/this/processes?take=2",
            &[("Accept", "application/x-protobuf")],
            None,
        )
        .await;
        assert_eq!(accept_pb.status, 200);
        assert_eq!(
            accept_pb.headers.get("content-type").map(String::as_str),
            Some("application/x-protobuf")
        );
        assert!(!accept_pb.body_bytes.is_empty());

        // 4. POST /api/exec with `cmd: "processes take 2 as protobuf"`
        let exec_pb = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(r#"{"cmd":"processes take 2 as protobuf"}"#),
        )
        .await;
        assert_eq!(exec_pb.status, 200);
        assert_eq!(
            exec_pb.headers.get("content-type").map(String::as_str),
            Some("application/x-protobuf")
        );
        assert_eq!(exec_pb.body_bytes, accept_pb.body_bytes);

        // 5. GET /api/this/processes?as=proto -> .proto3 schema
        let proto_q = http_request(
            srv.addr,
            "GET",
            "/api/this/processes?as=proto",
            &[],
            None,
        )
        .await;
        assert_eq!(proto_q.status, 200);
        assert_eq!(
            proto_q.headers.get("content-type").map(String::as_str),
            Some("text/x-protobuf; charset=utf-8")
        );
        assert!(proto_q.body.contains("message ProcessRecordBatch"));

        // 6. Display capture compression ladder & X-S2-Encoder header + invalid compression -> 400
        let raw_none = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.capture?width=128&compression=none&as=png",
            &[],
            None,
        )
        .await;
        assert_eq!(raw_none.status, 200);
        assert_eq!(
            raw_none.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert_eq!(
            raw_none.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(
            raw_none.headers.get("x-s2-encoder").map(String::as_str),
            Some("rust/raw-png")
        );
        assert_eq!(parse_png_ihdr(&raw_none.body_bytes).0, 128);

        let auto_def = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.capture?width=128&compression=auto",
            &[("Accept", "image/jpeg")],
            None,
        )
        .await;
        assert_eq!(auto_def.status, 200);
        assert_eq!(
            auto_def.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(
            auto_def.headers.get("x-s2-encoder").map(String::as_str),
            Some("rust/deflate-png")
        );

        let bad_comp = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/display.capture?compression=webp",
            &[],
            None,
        )
        .await;
        assert_eq!(bad_comp.status, 400);
        let bad_v: Value = serde_json::from_str(&bad_comp.body).unwrap();
        assert_eq!(bad_v["kind"], "parse");
    }

    #[tokio::test]
    async fn display_multipart_mixed_replace_stream_and_policy_work() {
        let srv = spawn_fixture_server().await;

        // 1. Simulated Lan caller gets 403 policy_denied BEFORE opening the multipart stream
        let denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?width=160&compression=auto&every=20ms&take=2&as=multipart/x-mixed-replace",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(denied.status, 403, "body: {}", denied.body);
        let den_v: Value = serde_json::from_str(&denied.body).unwrap();
        assert_eq!(den_v["kind"], "policy_denied");
        assert_eq!(den_v["namespace"], "system.display.capture");
        assert_eq!(den_v["verb"], "stream");
        assert_eq!(den_v["caller_ring"], "lan");

        // 2. Local caller streams 2 zero-Base64 multipart/x-mixed-replace frames
        let mp_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?width=160&compression=auto&every=20ms&take=2&within=3s&as=multipart/x-mixed-replace",
            &[],
            None,
        )
        .await;
        assert_eq!(mp_res.status, 200, "body: {}", mp_res.body);
        assert_eq!(
            mp_res.headers.get("content-type").map(String::as_str),
            Some("multipart/x-mixed-replace; boundary=s2-frame")
        );
        assert_eq!(
            mp_res.headers.get("cache-control").map(String::as_str),
            Some("no-cache")
        );
        assert_eq!(
            mp_res.headers.get("x-accel-buffering").map(String::as_str),
            Some("no")
        );

        let parts = parse_multipart_parts(&mp_res.body_bytes, "s2-frame");
        assert_eq!(parts.len(), 2, "expected 2 multipart display frames");
        for (idx, (hdrs, payload)) in parts.iter().enumerate() {
            assert_eq!(
                hdrs.get("content-type").map(String::as_str),
                Some("image/png")
            );
            assert_eq!(
                hdrs.get("content-length").map(String::as_str),
                Some(payload.len().to_string().as_str())
            );
            assert_eq!(
                hdrs.get("x-s2-seq").map(String::as_str),
                Some((idx + 1).to_string().as_str())
            );
            assert_eq!(hdrs.get("x-s2-monitor").map(String::as_str), Some("mon-1"));
            assert_eq!(hdrs.get("x-s2-width").map(String::as_str), Some("160"));
            assert_eq!(hdrs.get("x-s2-mode").map(String::as_str), Some("rgb"));
            assert_eq!(
                hdrs.get("x-s2-encoder").map(String::as_str),
                Some("rust/deflate-png")
            );
            assert!(
                hdrs.get("x-s2-motion")
                    .and_then(|s| s.parse::<f64>().ok())
                    .is_some()
            );
            assert!(
                hdrs.get("x-s2-changed-pct")
                    .and_then(|s| s.parse::<f64>().ok())
                    .is_some()
            );
            assert!(
                hdrs.get("x-s2-luma")
                    .and_then(|s| s.parse::<f64>().ok())
                    .is_some()
            );
            assert!(
                hdrs.get("x-s2-dominant-color")
                    .is_some_and(|c| c.starts_with('#') && c.len() == 7)
            );
            let (w, h, color_type) = parse_png_ihdr(payload);
            assert_eq!(w, 160);
            assert!(h > 0);
            assert_eq!(color_type, 2);
        }
    }

    #[tokio::test]
    async fn watch_binary_cbor_seq_and_protobuf_streams_work() {
        let srv = spawn_fixture_server().await;

        // 1. CBOR-Seq watch stream over metrics (RFC 8742 concatenated CBOR items)
        let cbor_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/metrics?every=20ms&take=2&within=3s&as=cbor-seq",
            &[],
            None,
        )
        .await;
        assert_eq!(cbor_res.status, 200, "body: {}", cbor_res.body);
        assert_eq!(
            cbor_res.headers.get("content-type").map(String::as_str),
            Some("application/cbor-seq")
        );
        assert_eq!(
            cbor_res.headers.get("cache-control").map(String::as_str),
            Some("no-cache")
        );
        let mut cursor = 0usize;
        let mut cbor_items = Vec::new();
        while cursor < cbor_res.body_bytes.len() {
            let (val, consumed) = cbor::decode_cbor_value(&cbor_res.body_bytes[cursor..])
                .expect("valid CBOR-Seq item");
            assert!(consumed > 0);
            cursor += consumed;
            cbor_items.push(val);
        }
        assert_eq!(cbor_items.len(), 2);
        for item in &cbor_items {
            assert_eq!(item["domain"], "metrics");
            assert!(item["row"]["id"].is_string());
        }

        // 2. Delimited Protobuf v3 watch stream over metrics
        let pb_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/metrics?every=20ms&take=2&within=3s&as=protobuf",
            &[],
            None,
        )
        .await;
        assert_eq!(pb_res.status, 200);
        assert_eq!(
            pb_res.headers.get("content-type").map(String::as_str),
            Some("application/x-protobuf")
        );
        let mut pb_cursor = 0usize;
        let mut pb_frames = 0usize;
        while pb_cursor < pb_res.body_bytes.len() {
            let (msg_len, vlen) =
                protobuf::decode_varint(&pb_res.body_bytes[pb_cursor..]).expect("frame varint");
            pb_cursor += vlen;
            assert!(msg_len > 0);
            let end = pb_cursor + (msg_len as usize);
            assert!(end <= pb_res.body_bytes.len());
            pb_cursor = end;
            pb_frames += 1;
        }
        assert_eq!(pb_frames, 2);

        // 3. CBOR-Seq watch stream over display.capture uses raw CBOR byte string ("data", zero Base64)
        let disp_cbor = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?width=96&every=20ms&take=1&within=3s&as=cbor-seq",
            &[],
            None,
        )
        .await;
        assert_eq!(disp_cbor.status, 200);
        assert_eq!(
            disp_cbor.headers.get("content-type").map(String::as_str),
            Some("application/cbor-seq")
        );
        let (item, consumed) =
            cbor::decode_cbor_item(&disp_cbor.body_bytes).expect("valid display CBOR item");
        assert_eq!(consumed, disp_cbor.body_bytes.len());
        let cbor::CborItem::Map(pairs) = item else {
            panic!("expected CBOR map for display stream item");
        };
        assert!(
            !pairs
                .iter()
                .any(|(k, _)| matches!(k, cbor::CborItem::Text(s) if s == "data_b64")),
            "display CBOR-Seq must not include Base64 `data_b64`"
        );
        let raw_png = pairs
            .iter()
            .find_map(|(k, v)| match (k, v) {
                (cbor::CborItem::Text(key), cbor::CborItem::Bytes(bytes)) if key == "data" => {
                    Some(bytes.as_slice())
                }
                _ => None,
            })
            .expect("expected raw CBOR major-2 `data` byte string");
        assert_eq!(parse_png_ihdr(raw_png).0, 96);
    }

    #[tokio::test]
    async fn system_events_sse_binary_and_proto_endpoints_work() {
        let srv = spawn_fixture_server().await;

        // 0. Root manifest documents /api/watch/system.events and /api/describe/proto/events
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(
            manifest["endpoints"]
                ["GET /api/watch/system.events?q=where category=audio.device&as=sse|cbor-seq|protobuf"]
                .is_string()
        );
        assert!(manifest["endpoints"]["GET /api/describe/proto/events"].is_string());

        // 1. GET /api/describe/proto/events -> 200, text/x-protobuf, message SystemEventRecord
        let proto_res =
            http_request(srv.addr, "GET", "/api/describe/proto/events", &[], None).await;
        assert_eq!(proto_res.status, 200, "body: {}", proto_res.body);
        assert_eq!(
            proto_res.headers.get("content-type").map(String::as_str),
            Some("text/x-protobuf; charset=utf-8")
        );
        assert!(proto_res.body.contains("syntax = \"proto3\";"));
        assert!(proto_res.body.contains("package s2.v1;"));
        assert!(proto_res.body.contains("message SystemEventRecord {"));

        // 2. GET /api/watch/system.events?take=1&within=1s -> SSE snapshot (category=system, event=ready) + done
        let sse_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/system.events?take=1&within=1s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(sse_res.status, 200, "body: {}", sse_res.body);
        assert!(
            sse_res
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.contains("text/event-stream"))
        );
        assert_eq!(
            sse_res.headers.get("cache-control").map(String::as_str),
            Some("no-cache")
        );
        let frames = parse_sse_frames(&sse_res.body);
        let event_names: Vec<&str> = frames.iter().map(|(ev, _)| ev.as_str()).collect();
        assert_eq!(
            event_names,
            vec!["snapshot", "done"],
            "unexpected SSE sequence, body:\n{}",
            sse_res.body
        );
        assert_eq!(frames[0].1["domain"], "system.events");
        assert_eq!(frames[0].1["row"]["category"], "system");
        assert_eq!(frames[0].1["row"]["event"], "ready");
        assert_eq!(frames[0].1["row"]["target"], "system.events");
        assert_eq!(frames[1].1["reason"], "complete");

        // 3. Alias `/api/watch/events` with `?as=cbor-seq` and `?as=protobuf` (plus `Accept` negotiation)
        let cbor_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/events?take=1&within=1s&as=cbor-seq",
            &[],
            None,
        )
        .await;
        assert_eq!(cbor_res.status, 200, "body: {}", cbor_res.body);
        assert_eq!(
            cbor_res.headers.get("content-type").map(String::as_str),
            Some("application/cbor-seq")
        );
        let (cbor_val, consumed) =
            cbor::decode_cbor_value(&cbor_res.body_bytes).expect("valid CBOR-Seq event");
        assert_eq!(consumed, cbor_res.body_bytes.len());
        assert_eq!(cbor_val["domain"], "system.events");
        assert_eq!(cbor_val["row"]["category"], "system");
        assert_eq!(cbor_val["row"]["event"], "ready");

        let pb_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/events?take=1&within=1s&as=protobuf",
            &[],
            None,
        )
        .await;
        assert_eq!(pb_res.status, 200, "body: {}", pb_res.body);
        assert_eq!(
            pb_res.headers.get("content-type").map(String::as_str),
            Some("application/x-protobuf")
        );
        let mut pb_cursor = 0usize;
        let mut pb_frames = 0usize;
        while pb_cursor < pb_res.body_bytes.len() {
            let (msg_len, vlen) =
                protobuf::decode_varint(&pb_res.body_bytes[pb_cursor..]).expect("frame varint");
            pb_cursor += vlen;
            assert!(msg_len > 0);
            let end = pb_cursor + (msg_len as usize);
            assert!(end <= pb_res.body_bytes.len());
            pb_cursor = end;
            pb_frames += 1;
        }
        assert_eq!(pb_frames, 1);

        // Accept header binary negotiation on `/api/watch/event` alias
        let accept_cbor = http_request(
            srv.addr,
            "GET",
            "/api/watch/event?take=1&within=1s",
            &[("Accept", "application/cbor-seq")],
            None,
        )
        .await;
        assert_eq!(accept_cbor.status, 200);
        assert_eq!(
            accept_cbor.headers.get("content-type").map(String::as_str),
            Some("application/cbor-seq")
        );
        let (accept_val, accept_consumed) =
            cbor::decode_cbor_value(&accept_cbor.body_bytes).expect("valid Accept CBOR-Seq event");
        assert_eq!(accept_consumed, accept_cbor.body_bytes.len());
        assert_eq!(accept_val["row"]["event"], "ready");

        // Remote LAN caller is denied under default TrustedMesh posture (PolicyVerb::Stream)
        let lan_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/system.events?take=1&within=1s",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_denied.status, 403, "body: {}", lan_denied.body);
        let den_v: Value = serde_json::from_str(&lan_denied.body).unwrap();
        assert_eq!(den_v["kind"], "policy_denied");
        assert_eq!(den_v["namespace"], "system.events");
        assert_eq!(den_v["verb"], "stream");
        assert_eq!(den_v["caller_ring"], "lan");
    }

    #[tokio::test]
    async fn tier0_namespace_watches_and_clipboard_policy_work() {
        let srv = spawn_fixture_server().await;

        // 1. GET /api/watch/audio.devices?take=1&within=1s -> 200 SSE with fixture audio device snapshot
        let audio_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio.devices?take=1&within=1s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(audio_res.status, 200, "body: {}", audio_res.body);
        assert!(
            audio_res
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.contains("text/event-stream"))
        );
        let audio_frames = parse_sse_frames(&audio_res.body);
        let audio_events: Vec<&str> = audio_frames.iter().map(|(ev, _)| ev.as_str()).collect();
        assert_eq!(
            audio_events,
            vec!["snapshot", "done"],
            "unexpected audio SSE sequence, body:\n{}",
            audio_res.body
        );
        assert_eq!(audio_frames[0].1["domain"], "system.audio.devices");
        assert!(audio_frames[0].1["row"]["id"].is_string());
        assert!(audio_frames[0].1["row"]["name"].is_string());

        // Alias `/api/watch/audio` also works (including protobuf binary framing)
        let audio_pb = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio?take=1&within=1s&as=protobuf",
            &[],
            None,
        )
        .await;
        assert_eq!(audio_pb.status, 200, "body: {}", audio_pb.body);
        assert_eq!(
            audio_pb.headers.get("content-type").map(String::as_str),
            Some("application/x-protobuf")
        );
        let (msg_len, vlen) =
            protobuf::decode_varint(&audio_pb.body_bytes).expect("audio protobuf varint");
        assert_eq!(vlen + (msg_len as usize), audio_pb.body_bytes.len());

        // 2. GET /api/watch/display.monitors?take=1&within=1s -> 200 SSE with fixture monitor snapshot
        let mon_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.monitors?take=1&within=1s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(mon_res.status, 200, "body: {}", mon_res.body);
        let mon_frames = parse_sse_frames(&mon_res.body);
        let mon_events: Vec<&str> = mon_frames.iter().map(|(ev, _)| ev.as_str()).collect();
        assert_eq!(
            mon_events,
            vec!["snapshot", "done"],
            "unexpected display.monitors SSE sequence, body:\n{}",
            mon_res.body
        );
        assert_eq!(mon_frames[0].1["domain"], "system.display.monitors");
        assert_eq!(mon_frames[0].1["row"]["id"], "mon-1");
        assert!(mon_frames[0].1["row"]["width"].as_u64().unwrap() > 0);

        // 3. GET /api/watch/appearance?take=1&within=1s -> 200 SSE with appearance snapshot
        let app_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/appearance?take=1&within=1s",
            &[("Accept", "text/event-stream")],
            None,
        )
        .await;
        assert_eq!(app_res.status, 200, "body: {}", app_res.body);
        let app_frames = parse_sse_frames(&app_res.body);
        assert_eq!(app_frames.len(), 2);
        assert_eq!(app_frames[0].0, "snapshot");
        assert_eq!(app_frames[0].1["domain"], "system.appearance");
        assert_eq!(app_frames[1].0, "done");

        // 4. GET /api/watch/clipboard?take=1 -> 403 Forbidden (policy_denied) under default policy
        let clip_res =
            http_request(srv.addr, "GET", "/api/watch/clipboard?take=1", &[], None).await;
        assert_eq!(clip_res.status, 403, "body: {}", clip_res.body);
        let clip_v: Value = serde_json::from_str(&clip_res.body).unwrap();
        assert_eq!(clip_v["kind"], "policy_denied");
        assert_eq!(clip_v["namespace"], "system.clipboard");
        assert_eq!(clip_v["verb"], "stream");
        assert_eq!(clip_v["required_ring"], "off");

        // `system.clipboard.mime` also enforces stream=Off under default policy
        let clip_mime_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/system.clipboard.mime?take=1",
            &[],
            None,
        )
        .await;
        assert_eq!(clip_mime_res.status, 403, "body: {}", clip_mime_res.body);
        let cm_v: Value = serde_json::from_str(&clip_mime_res.body).unwrap();
        assert_eq!(cm_v["kind"], "policy_denied");
        assert_eq!(cm_v["namespace"], "system.clipboard.mime");
        assert_eq!(cm_v["verb"], "stream");
    }

    #[tokio::test]
    async fn codec_describe_includes_media_codecs_and_active_taps() {
        let srv = spawn_fixture_server().await;

        // 0. Root discovery manifest advertises the new media pipeline watch endpoints
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"]["GET /api/watch/audio?as=wav|aac|mp3"].is_string());
        assert!(
            manifest["endpoints"]["GET /api/watch/display.capture?width=640&every=30hz&as=mp4"]
                .is_string()
        );
        assert!(manifest["endpoints"]["GET /api/watch/pipeline?src=...&as=mp4"].is_string());

        // 1. GET /api/describe/codec includes `media_codecs` and `active_taps` alongside existing fields
        let res = http_request(srv.addr, "GET", "/api/describe/codec", &[], None).await;
        assert_eq!(res.status, 200, "body: {}", res.body);
        let v: Value = serde_json::from_str(&res.body).unwrap();

        assert!(v["descriptor"]["entities"].is_array());
        assert!(v["stats"].is_object());
        assert!(v["display_encoders"].is_array());

        let codecs: Vec<&str> = v["media_codecs"]
            .as_array()
            .expect("media_codecs must be an array")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            codecs.contains(&"rust/wav"),
            "expected rust/wav in media_codecs, got {codecs:?}"
        );
        assert!(
            codecs.contains(&"rust/fmp4-muxer"),
            "expected rust/fmp4-muxer in media_codecs, got {codecs:?}"
        );

        assert_eq!(v["active_taps"]["audio_taps"], 0);
        assert_eq!(v["active_taps"]["display_streams"], 0);
        assert_eq!(v["active_taps"]["media_pipelines"], 0);
        assert_eq!(v["active_taps"]["total"], 0);
    }

    #[tokio::test]
    async fn watch_audio_as_wav_streams_valid_riff_wav_and_enforces_policy() {
        let srv = spawn_fixture_server().await;

        // 1. Local caller streaming `/api/watch/audio?take=2&within=1s&as=wav` gets valid RIFF/WAV + PCM bytes
        let wav_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio?take=2&within=1s&as=wav",
            &[],
            None,
        )
        .await;
        assert_eq!(wav_res.status, 200, "body: {}", wav_res.body);
        assert_eq!(
            wav_res.headers.get("content-type").map(String::as_str),
            Some("audio/wav")
        );
        assert_eq!(
            wav_res.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(
            wav_res.headers.get("x-accel-buffering").map(String::as_str),
            Some("no")
        );
        assert_eq!(
            wav_res.headers.get("x-s2-encoder").map(String::as_str),
            Some("rust/wav")
        );
        assert!(
            wav_res.body_bytes.len() > 44,
            "expected 44-byte RIFF/WAV header + live PCM bytes, got {} bytes",
            wav_res.body_bytes.len()
        );
        assert_eq!(&wav_res.body_bytes[0..4], b"RIFF");
        assert_eq!(&wav_res.body_bytes[8..16], b"WAVEfmt ");
        assert_eq!(&wav_res.body_bytes[36..40], b"data");

        // 2. Alias `/api/watch/audio/playback` and `/api/watch/audio.devices/playback` also stream valid WAV
        for path in [
            "/api/watch/audio/playback?take=1&within=1s&as=wav",
            "/api/watch/audio.devices/playback?take=1&within=1s&as=wav",
        ] {
            let res = http_request(srv.addr, "GET", path, &[], None).await;
            assert_eq!(res.status, 200, "{path} body: {}", res.body);
            assert_eq!(
                res.headers.get("content-type").map(String::as_str),
                Some("audio/wav")
            );
            assert!(res.body_bytes.len() > 44, "{path} missing PCM payload");
            assert_eq!(&res.body_bytes[0..4], b"RIFF");
            assert_eq!(&res.body_bytes[8..16], b"WAVEfmt ");
            assert_eq!(&res.body_bytes[36..40], b"data");
        }

        // 3. Simulated remote `Lan` caller requesting `/api/watch/audio/mic?as=wav` is strictly denied (403)
        let mic_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio/mic?as=wav",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(mic_denied.status, 403, "body: {}", mic_denied.body);
        let den_v: Value = serde_json::from_str(&mic_denied.body).unwrap();
        assert_eq!(den_v["kind"], "policy_denied");
        assert_eq!(den_v["namespace"], "system.audio.devices.recording");
        assert_eq!(den_v["verb"], "stream");
        assert_eq!(den_v["caller_ring"], "lan");

        // Alias `/api/watch/audio.devices/recording?as=wav` is also denied for `Lan`
        let rec_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/audio.devices/recording?as=wav",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(rec_denied.status, 403, "body: {}", rec_denied.body);
        let rec_v: Value = serde_json::from_str(&rec_denied.body).unwrap();
        assert_eq!(rec_v["kind"], "policy_denied");
        assert_eq!(rec_v["namespace"], "system.audio.devices.recording");
    }

    #[tokio::test]
    async fn watch_pipeline_file_source_strictly_blocks_remote_callers() {
        let srv = spawn_fixture_server().await;

        // 1. Simulated `Lan` caller is strictly blocked on `system.file.read` BEFORE touching disk
        let lan_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/pipeline?src=file://./pic.ppm&as=mjpeg",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_denied.status, 403, "body: {}", lan_denied.body);
        let den_v: Value = serde_json::from_str(&lan_denied.body).unwrap();
        assert_eq!(den_v["kind"], "policy_denied");
        assert_eq!(den_v["namespace"], "system.file.read");
        assert_eq!(den_v["verb"], "stream");
        assert_eq!(den_v["required_ring"], "local");
        assert_eq!(den_v["caller_ring"], "lan");

        // 2. Local caller can stream a reactive `.ppm` image via `multipart/x-mixed-replace`
        let tmp_path = std::env::temp_dir().join(format!(
            "s2-web-pipeline-file-{}.ppm",
            std::process::id()
        ));
        let mut ppm = b"P6\n4 4\n255\n".to_vec();
        for _ in 0..16 {
            ppm.extend_from_slice(&[0x22, 0x88, 0xEE]);
        }
        std::fs::write(&tmp_path, &ppm).expect("write temp ppm");

        let slash_path = tmp_path.to_string_lossy().replace('\\', "/");
        let file_uri = if slash_path.starts_with('/') {
            format!("file://{slash_path}")
        } else {
            format!("file:///{slash_path}")
        };
        let encoded_src = percent_encode_query_component(&format!("\"{file_uri}\""));
        let req_path = format!("/api/watch/pipeline?src={encoded_src}&take=1&within=2s&as=mjpeg");

        let local_res = http_request(srv.addr, "GET", &req_path, &[], None).await;
        let _ = std::fs::remove_file(&tmp_path);

        assert_eq!(local_res.status, 200, "body: {}", local_res.body);
        assert_eq!(
            local_res.headers.get("content-type").map(String::as_str),
            Some("multipart/x-mixed-replace; boundary=s2-frame")
        );
        let parts = parse_multipart_parts(&local_res.body_bytes, "s2-frame");
        assert_eq!(parts.len(), 1);
        let (hdrs, payload) = &parts[0];
        assert_eq!(hdrs.get("content-type").map(String::as_str), Some("image/png"));
        let (w, h, _) = parse_png_ihdr(payload);
        assert_eq!((w, h), (4, 4));
    }

    #[tokio::test]
    async fn watch_display_capture_as_mp4_enforces_local_policy_and_routes_cleanly() {
        let srv = spawn_fixture_server().await;

        // 1. Simulated `Lan` caller is denied on `system.display.capture` (403 policy_denied)
        let lan_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?width=640&every=30hz&as=mp4",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_denied.status, 403, "body: {}", lan_denied.body);
        let den_v: Value = serde_json::from_str(&lan_denied.body).unwrap();
        assert_eq!(den_v["kind"], "policy_denied");
        assert_eq!(den_v["namespace"], "system.display.capture");
        assert_eq!(den_v["verb"], "stream");
        assert_eq!(den_v["caller_ring"], "lan");

        // 2. Local caller routes cleanly through `subscribe_media_pipeline` and receives
        //    `CapabilityUnavailable` (501) on FixtureAdapter with `multipart/x-mixed-replace` sibling hint
        for path in [
            "/api/watch/display.capture?width=640&every=30hz&as=mp4",
            "/api/watch/screen.capture/mon-1?width=640&audio=playback&as=mp4",
            "/api/watch/screen.capture+audio?width=640&every=30hz&as=mp4",
            "/api/watch/pipeline?src=screen.capture%20%2B%20audio&width=640&every=30hz&as=mp4",
        ] {
            let res = http_request(srv.addr, "GET", path, &[], None).await;
            assert_eq!(res.status, 501, "{path} body: {}", res.body);
            let v: Value = serde_json::from_str(&res.body).unwrap();
            assert_eq!(v["kind"], "capability_unavailable", "{path} body: {}", res.body);
            assert!(
                v["hint"]
                    .as_str()
                    .is_some_and(|h| h.contains("multipart/x-mixed-replace")),
                "{path} expected multipart/x-mixed-replace sibling hint, got: {}",
                res.body
            );
        }

        // 3. Direct multi-track `+` path enforces strictest-ring policy across tracks for `Lan`
        let combo_denied = http_request(
            srv.addr,
            "GET",
            "/api/watch/screen.capture+audio?width=640&every=30hz&as=mp4",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(combo_denied.status, 403, "body: {}", combo_denied.body);
        let combo_v: Value = serde_json::from_str(&combo_denied.body).unwrap();
        assert_eq!(combo_v["kind"], "policy_denied");
        assert_eq!(combo_v["namespace"], "system.display.capture");
        assert_eq!(combo_v["verb"], "stream");
    }

    #[tokio::test]
    async fn watch_hw_bitrate_and_file_media_pipeline_params_validate_and_enforce_policy() {
        let srv = spawn_fixture_server().await;

        // 1. `GET /api/watch/display.capture?as=mp4&hw=off&bitrate=2M` parses cleanly
        //    and enforces `local` policy (`403` from LAN, `501` on local FixtureAdapter).
        let lan_mp4 = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?as=mp4&hw=off&bitrate=2M",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_mp4.status, 403, "body: {}", lan_mp4.body);
        let lan_v: Value = serde_json::from_str(&lan_mp4.body).unwrap();
        assert_eq!(lan_v["kind"], "policy_denied");
        assert_eq!(lan_v["namespace"], "system.display.capture");
        assert_eq!(lan_v["verb"], "stream");
        assert_eq!(lan_v["caller_ring"], "lan");

        let local_mp4 = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?as=mp4&hw=off&bitrate=2M",
            &[],
            None,
        )
        .await;
        assert_eq!(local_mp4.status, 501, "body: {}", local_mp4.body);
        let local_v: Value = serde_json::from_str(&local_mp4.body).unwrap();
        assert_eq!(local_v["kind"], "capability_unavailable");

        // 2. Invalid `?hw=turbo` returns `400` with helpful hint
        let bad_hw = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?as=mp4&hw=turbo",
            &[],
            None,
        )
        .await;
        assert_eq!(bad_hw.status, 400, "body: {}", bad_hw.body);
        let bad_hw_v: Value = serde_json::from_str(&bad_hw.body).unwrap();
        assert_eq!(bad_hw_v["kind"], "parse");
        assert!(
            bad_hw_v["hint"]
                .as_str()
                .is_some_and(|h| h.contains("auto") && h.contains("on") && h.contains("off")),
            "expected helpful hw hint, got: {}",
            bad_hw.body
        );

        // Invalid `?bitrate=fast` also returns `400` with helpful hint
        let bad_br = http_request(
            srv.addr,
            "GET",
            "/api/watch/display.capture?as=mp4&bitrate=fast",
            &[],
            None,
        )
        .await;
        assert_eq!(bad_br.status, 400, "body: {}", bad_br.body);
        let bad_br_v: Value = serde_json::from_str(&bad_br.body).unwrap();
        assert_eq!(bad_br_v["kind"], "parse");

        // 3. `GET /api/watch/pipeline?src=file://./clip.mkv&as=mp4&hw=auto&bitrate=4M`
        //    returns `403` from LAN (`system.file.read` strictly local)
        let lan_file = http_request(
            srv.addr,
            "GET",
            "/api/watch/pipeline?src=file://./clip.mkv&as=mp4&hw=auto&bitrate=4M",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_file.status, 403, "body: {}", lan_file.body);
        let lan_file_v: Value = serde_json::from_str(&lan_file.body).unwrap();
        assert_eq!(lan_file_v["kind"], "policy_denied");
        assert_eq!(lan_file_v["namespace"], "system.file.read");
        assert_eq!(lan_file_v["verb"], "stream");
        assert_eq!(lan_file_v["required_ring"], "local");
        assert_eq!(lan_file_v["caller_ring"], "lan");

        // 4. `GET /api/watch/pipeline?src=file://./clip.mkv&audio=off&video=on&loop=true&as=mp4&hw=on&bitrate=2.5M`
        //    and `?q=watch ...` form both parse cleanly and enforce `system.file.read` strictly local
        let lan_file_opts = http_request(
            srv.addr,
            "GET",
            "/api/watch/pipeline?src=file://./clip.mkv&audio=off&video=on&loop=true&as=mp4&hw=on&bitrate=2.5M",
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_file_opts.status, 403, "body: {}", lan_file_opts.body);
        let opts_v: Value = serde_json::from_str(&lan_file_opts.body).unwrap();
        assert_eq!(opts_v["namespace"], "system.file.read");

        let q_expr = percent_encode_query_component(
            "watch 'file://./clip.mkv' width=640 audio=on loop=true hw=auto as mp4",
        );
        let lan_q = http_request(
            srv.addr,
            "GET",
            &format!("/api/watch/pipeline?q={q_expr}&hw=off&bitrate=1500k"),
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_q.status, 403, "body: {}", lan_q.body);
        let lan_q_v: Value = serde_json::from_str(&lan_q.body).unwrap();
        assert_eq!(lan_q_v["kind"], "policy_denied");
        assert_eq!(lan_q_v["namespace"], "system.file.read");

        // Direct unit checks on bitrate parser rules
        assert_eq!(parse_bitrate_param("64").unwrap(), 64);
        assert_eq!(parse_bitrate_param("1500k").unwrap(), 1500);
        assert_eq!(parse_bitrate_param("2.5M").unwrap(), 2500);
        assert_eq!(parse_bitrate_param("4M").unwrap(), 4000);
        assert_eq!(parse_bitrate_param("8M").unwrap(), 8000);
        assert_eq!(parse_bitrate_param("100000").unwrap(), 100_000);
        assert!(parse_bitrate_param("0").is_err());
        assert!(parse_bitrate_param("-2M").is_err());
        assert!(parse_bitrate_param("turbo").is_err());
    }

    #[tokio::test]
    async fn setup_endpoint_and_exec_setup_return_report_and_validate_category() {
        let srv = spawn_fixture_server().await;

        // 1. GET /api/this/setup (unfiltered)
        let res = http_request(srv.addr, "GET", "/api/this/setup", &[], None).await;
        assert_eq!(res.status, 200, "body: {}", res.body);
        let v: Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(v["kind"], "setup");
        assert_eq!(v["host"], "node-zero");
        assert_eq!(v["ready_for_core"], true);
        assert_eq!(v["ready_for_fleet"], true);
        assert!(v["items"].is_array());
        // Verify deserialization into typed SetupReport succeeds seamlessly
        let typed: s2_spec::SetupReport = serde_json::from_str(&res.body).unwrap();
        assert_eq!(typed.host, "node-zero");
        assert!(typed.ready_for_core);

        // 2. GET /api/this/setup?category=network
        let cat_res =
            http_request(srv.addr, "GET", "/api/this/setup?category=network", &[], None).await;
        assert_eq!(cat_res.status, 200, "body: {}", cat_res.body);
        let cat_v: Value = serde_json::from_str(&cat_res.body).unwrap();
        assert_eq!(cat_v["kind"], "setup");
        assert_eq!(cat_v["host"], "node-zero");
        assert!(cat_v["items"].is_array());

        // 3. Invalid category returns 400 with helpful hint
        let bad_res =
            http_request(srv.addr, "GET", "/api/this/setup?category=bogus", &[], None).await;
        assert_eq!(bad_res.status, 400, "body: {}", bad_res.body);
        let bad_v: Value = serde_json::from_str(&bad_res.body).unwrap();
        assert_eq!(bad_v["kind"], "parse");
        assert!(
            bad_v["error"]
                .as_str()
                .is_some_and(|e| e.contains("unknown setup category")),
            "unexpected error: {}",
            bad_res.body
        );
        assert!(
            bad_v["hint"]
                .as_str()
                .is_some_and(|h| h.contains("network") && h.contains("privileges") && h.contains("daemon")),
            "expected category hint: {}",
            bad_res.body
        );

        // 4. POST /api/exec {"cmd": "setup"} works seamlessly (even under read-only semantics)
        let exec_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(r#"{"cmd":"setup"}"#),
        )
        .await;
        assert_eq!(exec_res.status, 200, "body: {}", exec_res.body);
        let exec_v: Value = serde_json::from_str(&exec_res.body).unwrap();
        assert_eq!(exec_v["kind"], "setup");
        assert_eq!(exec_v["host"], "node-zero");
        assert_eq!(exec_v["ready_for_core"], true);
    }

    #[tokio::test]
    async fn degraded_observation_coverage_propagates_across_http_and_mcp() {
        struct DegradedServicesAdapter;

        impl s2_engine::PlatformAdapter for DegradedServicesAdapter {
            fn info(&self) -> s2_spec::AdapterInfo {
                s2_spec::AdapterInfo {
                    adapter_id: "fixture/degraded-http".into(),
                    os_family: "linux".into(),
                    arch: "x86_64".into(),
                    elevation: s2_spec::ElevationLevel::standard,
                    caller_user: "test".into(),
                    capabilities: vec!["procfs".into(), "systemd".into()],
                }
            }
            fn host_facts(&self) -> Result<s2_engine::HostFacts, S2Error> {
                Ok(s2_engine::HostFacts {
                    hostname: "degraded-node".into(),
                    os_family: "linux".into(),
                    os_version: "FixtureOS".into(),
                    kernel_build: "6.18.0".into(),
                    arch: "x86_64".into(),
                    cpu_brand: "Test CPU".into(),
                    physical_cores: 4,
                    logical_cpus: 4,
                    cpu_usage_ratio: 0.05,
                    uptime_secs: 42,
                })
            }
            fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
                Ok(Vec::new())
            }
            fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
                Ok(Vec::new())
            }
            fn devices(
                &self,
            ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
                Ok((Vec::new(), Vec::new()))
            }
            fn services(&self, _: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
                Err(S2Error::Adapter("dbus permission denied".into()))
            }
            fn service_dependencies(&self) -> Result<Vec<s2_spec::ServiceDependency>, S2Error> {
                Ok(Vec::new())
            }
            fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
                Ok(Vec::new())
            }
            fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
                Ok(Vec::new())
            }
            fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
                Ok(Vec::new())
            }
            fn service_verb(
                &self,
                id: &str,
                _: s2_spec::ServiceVerb,
                _: bool,
            ) -> Result<s2_spec::MutationReceipt, S2Error> {
                Err(S2Error::NotFound {
                    domain: "services".into(),
                    id: id.into(),
                })
            }
        }

        let engine = Arc::new(S2Engine::new(Arc::new(DegradedServicesAdapter)));
        let srv = spawn_server(engine, ServeOptions::default()).await;

        // 1. GET /api/this/doctor -> indeterminate + partial coverage + gap reason
        let doc = http_request(srv.addr, "GET", "/api/this/doctor", &[], None).await;
        assert_eq!(doc.status, 200, "body: {}", doc.body);
        let doc_v: Value = serde_json::from_str(&doc.body).unwrap();
        assert_eq!(doc_v["health"], "indeterminate");
        assert_eq!(doc_v["coverage"]["state"], "partial");
        assert_eq!(doc_v["coverage"]["degraded_domains"], 1);
        assert_eq!(doc_v["total_checks_evaluated"], 0);

        // 2. GET /api/this -> indeterminate + partial coverage
        let this_r = http_request(srv.addr, "GET", "/api/this", &[], None).await;
        assert_eq!(this_r.status, 200);
        let this_v: Value = serde_json::from_str(&this_r.body).unwrap();
        assert_eq!(this_v["health"], "indeterminate");
        assert_eq!(this_v["coverage"]["state"], "partial");

        // 3. GET /api/this/card -> indeterminate + partial coverage
        let card_r = http_request(srv.addr, "GET", "/api/this/card", &[], None).await;
        assert_eq!(card_r.status, 200);
        let card_v: Value = serde_json::from_str(&card_r.body).unwrap();
        assert_eq!(card_v["health"], "indeterminate");
        assert_eq!(card_v["coverage"], "partial");

        // 4. Streamable HTTP MCP `s2_exec` {"cmd":"doctor"} carries the identical verdict
        let mcp_body = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"doctor"}}}"#;
        let mcp_r = http_request(
            srv.addr,
            "POST",
            "/mcp",
            &[("Content-Type", "application/json")],
            Some(mcp_body),
        )
        .await;
        assert_eq!(mcp_r.status, 200, "body: {}", mcp_r.body);
        assert!(mcp_r.body.contains("indeterminate"));
        assert!(mcp_r.body.contains("dbus permission denied"));
    }

    #[tokio::test]
    async fn remote_mutations_require_verified_identity_and_explicit_authorization() {
        let srv = spawn_fixture_server().await;
        let lan_headers = [
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.168.1.250"),
        ];

        // 1. Unverified LAN caller cannot mutate services via POST /api/exec
        let live_stop = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &lan_headers,
            Some(r#"{"cmd":"service Spooler stop"}"#),
        )
        .await;
        assert_eq!(live_stop.status, 403, "body: {}", live_stop.body);
        assert!(live_stop.body.contains("policy_denied"));

        // 2. Dry-run planning remains allowed for non-mutating inspection
        let dry_stop = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &lan_headers,
            Some(r#"{"cmd":"service Spooler stop --dry-run"}"#),
        )
        .await;
        assert_eq!(dry_stop.status, 200, "body: {}", dry_stop.body);

        // 3. Unverified LAN caller cannot proxy remote mutations via POST /api/lan/{target}/exec
        let lan_proxy = http_request(
            srv.addr,
            "POST",
            "/api/lan/peer-a/exec",
            &lan_headers,
            Some(r#"{"cmd":"service Spooler stop"}"#),
        )
        .await;
        assert_eq!(lan_proxy.status, 403, "body: {}", lan_proxy.body);
        assert!(lan_proxy.body.contains("policy_denied"));

        // 4. Even if policy sets `system.services` write=lan, unverified LAN callers stay blocked
        let put_pol = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"namespace":"system.services","write":"lan"}"#),
        )
        .await;
        assert_eq!(put_pol.status, 200, "body: {}", put_pol.body);
        let still_blocked = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &lan_headers,
            Some(r#"{"cmd":"service Spooler stop"}"#),
        )
        .await;
        assert_eq!(still_blocked.status, 403, "body: {}", still_blocked.body);
        assert!(still_blocked.body.contains("verified Koi mesh identity"));
    }

    #[tokio::test]
    async fn s2_04_versioned_wire_query_protocol_and_capability_caller_ring_reconciliation() {
        let srv = spawn_fleet_server(ServeOptions::default()).await;

        // 1. Versioned WireQuery v1 succeeds on POST /api/exec
        let v1_body = json!({
            "version": s2_spec::WIRE_QUERY_PROTOCOL_VERSION,
            "domain": "services",
            "wire_query": {
                "filter": { "field": "status", "op": "eq", "value": "up" },
                "order_by": [{ "field": "working_set_mb", "dir": "desc" }],
                "take": 2,
                "select": ["id", "status", "working_set_mb"]
            },
            "details": false
        })
        .to_string();
        let v1_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&v1_body),
        )
        .await;
        assert_eq!(v1_res.status, 200, "body: {}", v1_res.body);
        let v1_json: Value = serde_json::from_str(&v1_res.body).unwrap();
        assert_eq!(v1_json["kind"], "query_result");
        assert_eq!(v1_json["count"], 2);
        assert_eq!(v1_json["rows"][0]["id"], "EventLog");
        assert_eq!(v1_json["rows"][1]["id"], "RpcSs");

        // 2. Unsupported version 99 -> HTTP 426 Upgrade Required + kind: "unsupported_version"
        let v99_body = json!({
            "version": 99,
            "domain": "services",
            "wire_query": {}
        })
        .to_string();
        let v99_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&v99_body),
        )
        .await;
        assert_eq!(v99_res.status, 426, "body: {}", v99_res.body);
        let v99_json: Value = serde_json::from_str(&v99_res.body).unwrap();
        assert_eq!(v99_json["kind"], "unsupported_version");

        // 3. Capability reconciliation honors caller trust ring across GET /api/this/capabilities
        //    AND POST /api/exec `describe display.capture`
        let local_caps = http_request(
            srv.addr,
            "GET",
            "/api/this/capabilities?q=where%20namespace=system.display.capture",
            &[],
            None,
        )
        .await;
        assert_eq!(local_caps.status, 200, "body: {}", local_caps.body);
        let local_caps_v: Value = serde_json::from_str(&local_caps.body).unwrap();
        assert_eq!(local_caps_v["rows"][0]["status"], "available");
        assert_eq!(local_caps_v["rows"][0]["caller_permitted"], true);

        let lan_caps = http_request(
            srv.addr,
            "GET",
            "/api/this/capabilities?q=where%20namespace=system.display.capture",
            &[("X-Forwarded-For", "192.168.1.99")],
            None,
        )
        .await;
        assert_eq!(lan_caps.status, 200, "body: {}", lan_caps.body);
        let lan_caps_v: Value = serde_json::from_str(&lan_caps.body).unwrap();
        assert_eq!(lan_caps_v["rows"][0]["status"], "permission_denied");
        assert_eq!(lan_caps_v["rows"][0]["caller_permitted"], false);
        assert!(lan_caps_v["rows"][0]["unavailable_reason"].is_string());

        let lan_desc = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", "192.168.1.99"),
            ],
            Some(r#"{"cmd":"describe display.capture"}"#),
        )
        .await;
        assert_eq!(lan_desc.status, 200, "body: {}", lan_desc.body);
        let lan_desc_v: Value = serde_json::from_str(&lan_desc.body).unwrap();
        assert_eq!(lan_desc_v["status"], "permission_denied");
        assert_eq!(lan_desc_v["caller_permitted"], false);

        // 4. Read-only daemon clamps Exec actions to permission_denied while keeping Rw readable
        let ro_srv = spawn_fleet_server(ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        }).await;
        let ro_sync = http_request(
            ro_srv.addr,
            "GET",
            "/api/this/capabilities?q=where%20namespace=system.clock.sync",
            &[],
            None,
        )
        .await;
        assert_eq!(ro_sync.status, 200, "body: {}", ro_sync.body);
        let ro_sync_v: Value = serde_json::from_str(&ro_sync.body).unwrap();
        assert_eq!(ro_sync_v["rows"][0]["status"], "permission_denied");
        assert_eq!(ro_sync_v["rows"][0]["caller_permitted"], false);
        assert_eq!(ro_sync_v["rows"][0]["exposure"], "run:off");

        let ro_vol = http_request(
            ro_srv.addr,
            "GET",
            "/api/this/capabilities?q=where%20namespace=system.audio.volume",
            &[],
            None,
        )
        .await;
        assert_eq!(ro_vol.status, 200, "body: {}", ro_vol.body);
        let ro_vol_v: Value = serde_json::from_str(&ro_vol.body).unwrap();
        assert_eq!(ro_vol_v["rows"][0]["status"], "available");
        assert_eq!(ro_vol_v["rows"][0]["caller_permitted"], true);
        assert_eq!(ro_vol_v["rows"][0]["exposure"], "r:mesh w:off");
    }

    #[tokio::test]
    async fn s2_04_cross_surface_query_parity_local_http_mcp_watch_and_fleet() {
        use s2_engine::{FleetProvider, classify_s2_error_for_fleet};
        use s2_spec::{CardMode, FleetFailureKind, MachineCard, VersionedWireQuery};

        struct SinglePeerFixtureFleet;

        impl FleetProvider for SinglePeerFixtureFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(vec![s2_engine::assemble_machine_card(
                    &s2_engine::FixtureAdapter,
                    CardMode::Ro,
                    7722,
                )?])
            }
            fn remote_exec(&self, _peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
                S2Engine::new(Arc::new(s2_engine::FixtureAdapter)).execute_str(cmd)
            }
            fn supports_wire_query(&self) -> bool {
                true
            }
            fn remote_wire_query(
                &self,
                _peer: &MachineCard,
                req: &VersionedWireQuery,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                let domain = CanonicalDomain::parse(&req.domain).ok_or_else(|| {
                    (
                        FleetFailureKind::QueryError,
                        format!("unknown domain `{}`", req.domain),
                    )
                })?;
                S2Engine::new(Arc::new(s2_engine::FixtureAdapter))
                    .execute_wire_query_with_details(
                        domain,
                        req.wire_query.clone(),
                        req.point_key.as_deref(),
                        req.details,
                    )
                    .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
            }
        }

        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(s2_engine::FixtureAdapter),
            Arc::new(SinglePeerFixtureFleet),
        ));
        let app = build_router_with_options(Arc::clone(&engine), ServeOptions::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_handle = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        let query_tail =
            "where status=up orderby working_set_mb desc take 2 select id,status,working_set_mb";
        let full_cmd = format!("services {query_tail}");

        // Surface 1: Local S2Engine::execute_str
        let local_rows = match engine.execute_str(&full_cmd).unwrap() {
            S2Response::QueryResult { rows, .. } => rows,
            other => panic!("expected QueryResult, got {other:?}"),
        };
        let expected_rows = vec![
            json!({"id": "EventLog", "status": "up", "working_set_mb": 34}),
            json!({"id": "RpcSs", "status": "up", "working_set_mb": 28}),
        ];
        assert_eq!(local_rows, expected_rows);

        // Surface 2a: HTTP GET /api/this/services?q=...
        let get_url = format!(
            "/api/this/services?q={}",
            percent_encode_query_component(query_tail)
        );
        let get_res = http_request(addr, "GET", &get_url, &[], None).await;
        assert_eq!(get_res.status, 200, "body: {}", get_res.body);
        let get_v: Value = serde_json::from_str(&get_res.body).unwrap();
        assert_eq!(get_v["rows"], Value::Array(expected_rows.clone()));

        // Surface 2b: HTTP POST /api/exec (cmd)
        let exec_cmd_body = json!({"cmd": full_cmd}).to_string();
        let exec_cmd_res = http_request(
            addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&exec_cmd_body),
        )
        .await;
        assert_eq!(exec_cmd_res.status, 200, "body: {}", exec_cmd_res.body);
        let exec_cmd_v: Value = serde_json::from_str(&exec_cmd_res.body).unwrap();
        assert_eq!(exec_cmd_v["rows"], Value::Array(expected_rows.clone()));

        // Surface 2c: HTTP POST /api/exec (versioned WireQuery)
        let parsed_dq = parse_domain_query_str(CanonicalDomain::Services, query_tail).unwrap();
        let wire_body = serde_json::to_string(&VersionedWireQuery::new(
            "services",
            None,
            parsed_dq.wire_query,
            false,
        ))
        .unwrap();
        let exec_wire_res = http_request(
            addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&wire_body),
        )
        .await;
        assert_eq!(exec_wire_res.status, 200, "body: {}", exec_wire_res.body);
        let exec_wire_v: Value = serde_json::from_str(&exec_wire_res.body).unwrap();
        assert_eq!(exec_wire_v["rows"], Value::Array(expected_rows.clone()));

        // Surface 3: HTTP MCP POST /mcp (s2_exec)
        let mcp_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "s2_exec",
                "arguments": { "cmd": full_cmd }
            }
        })
        .to_string();
        let mcp_res = http_request(
            addr,
            "POST",
            "/mcp",
            &[("Content-Type", "application/json")],
            Some(&mcp_body),
        )
        .await;
        assert_eq!(mcp_res.status, 200, "body: {}", mcp_res.body);
        let mcp_env: Value = serde_json::from_str(&mcp_res.body).unwrap();
        let mcp_text = mcp_env["result"]["content"][0]["text"].as_str().unwrap();
        let mcp_payload: Value = serde_json::from_str(mcp_text).unwrap();
        assert_eq!(mcp_payload["rows"], Value::Array(expected_rows.clone()));

        // Surface 4: Watch initial snapshot (`watch services where status=up orderby working_set_mb desc take 2 select id,status,working_set_mb`)
        let watch_spec = match parse_command_str(&format!("watch {full_cmd} within 2s")).unwrap() {
            S2Command::Watch(s) => s,
            other => panic!("expected Watch, got {other:?}"),
        };
        let mut watch_stream = engine.watch(watch_spec);
        let mut watch_rows = Vec::new();
        while let Some(item) = watch_stream.next().await {
            let ev = item.expect("watch snapshot event ok");
            assert_eq!(ev.event, StreamEventKind::snapshot);
            watch_rows.push(ev.row);
        }
        assert_eq!(watch_rows, expected_rows);

        // Surface 5: Fleet fixture (`lan/all ...` AND `lan/all global ...`)
        match engine.execute_str(&format!("lan/all {full_cmd}")).unwrap() {
            S2Response::FleetResult {
                results, failures, ..
            } => {
                assert!(failures.is_empty());
                assert_eq!(results.len(), 1);
                match &results[0].response {
                    S2Response::QueryResult { rows, .. } => assert_eq!(rows, &expected_rows),
                    other => panic!("expected QueryResult from fleet peer, got {other:?}"),
                }
            }
            other => panic!("expected FleetResult, got {other:?}"),
        }

        match engine
            .execute_str(&format!("lan/all global {full_cmd}"))
            .unwrap()
        {
            S2Response::FleetResult {
                aggregation: Some(agg),
                failures,
                ..
            } => {
                assert!(failures.is_empty());
                assert_eq!(agg.rows, expected_rows);
            }
            other => panic!("expected global FleetResult, got {other:?}"),
        }

        srv_handle.abort();
    }

    #[tokio::test]
    async fn s2_05_workload_recommendation_http_exec_and_mcp_parity_under_read_only() {
        use s2_engine::{FleetProvider, WorkloadDecision, WorkloadReasonCode};
        use s2_spec::{
            CardHealth, CardMode, CardTrust, CoverageState, FleetFailureKind, MachineCard,
            MemoryEvidence, MemoryMeasurementKind, MemoryMedium, MemoryPool, RawMemoryPoolAtom,
            VersionedWireQuery,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        struct DemoWorkloadFleet {
            unverified_queries: Arc<AtomicUsize>,
        }

        impl DemoWorkloadFleet {
            fn card(id: &str, trust: CardTrust, gpu: &str, vram_mb: u64) -> MachineCard {
                MachineCard {
                    id: id.into(),
                    address: "192.168.50.10".into(),
                    port: 7722,
                    os: "Linux".into(),
                    distro: "Debian 13".into(),
                    arch: "x86_64".into(),
                    init: "systemd".into(),
                    mode: CardMode::Ro,
                    cpu_brand: "AMD Ryzen 9".into(),
                    cpu_cores: 12,
                    cpu_threads: 24,
                    dram_mb: 32 * 1024,
                    gpu: gpu.into(),
                    vram_mb,
                    storage_gb: 512,
                    storage_buses: "nvme".into(),
                    caps: "systemd".into(),
                    health: CardHealth::Ok,
                    anomalies: 0,
                    coverage: CoverageState::Available,
                    trust,
                    https_url: format!("https://s2.{id}.internal"),
                }
            }

            fn pools_resp(vram_free_gib: u64) -> S2Response {
                let dram = MemoryPool::from_measured(
                    RawMemoryPoolAtom {
                        id: "dram-system".into(),
                        name: "System Physical DRAM".into(),
                        medium: MemoryMedium::dram,
                        adapter: "system".into(),
                        total_mb: 32 * 1024,
                        used_mb: 8 * 1024,
                        available_mb: 24 * 1024,
                    },
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:proc_meminfo".into(),
                        reported_free_mb: Some(24 * 1024),
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                );
                let vram = MemoryPool::from_measured(
                    RawMemoryPoolAtom {
                        id: "vram-gpu-0".into(),
                        name: "RTX 4090 VRAM".into(),
                        medium: MemoryMedium::vram,
                        adapter: "RTX 4090".into(),
                        total_mb: 24 * 1024,
                        used_mb: (24 - vram_free_gib) * 1024,
                        available_mb: vram_free_gib * 1024,
                    },
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:nvidia-smi".into(),
                        reported_free_mb: Some(vram_free_gib * 1024),
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                );
                S2Response::QueryResult {
                    domain: "memory".into(),
                    archetype: "pool_and_claims".into(),
                    count: 2,
                    total_unfiltered: 2,
                    rows: vec![
                        serde_json::to_value(dram).unwrap(),
                        serde_json::to_value(vram).unwrap(),
                    ],
                    details: true,
                    applied_wire_query: WireQuery::default(),
                }
            }
        }

        impl FleetProvider for DemoWorkloadFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(vec![
                    Self::card("peer-a", CardTrust::Verified, "RTX 4090", 24 * 1024),
                    Self::card("peer-b", CardTrust::Verified, "RTX 4090", 24 * 1024),
                    Self::card("peer-d", CardTrust::Verified, "none", 0),
                    Self::card("peer-e", CardTrust::Verified, "RTX 4090", 24 * 1024),
                    Self::card("peer-f", CardTrust::Ambient, "RTX 4090", 24 * 1024),
                ])
            }

            fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
                self.remote_wire_query(
                    peer,
                    &VersionedWireQuery::new(cmd, None, WireQuery::default(), true),
                )
                .map_err(|(_, msg)| S2Error::Adapter(msg))
            }

            fn supports_wire_query(&self) -> bool {
                true
            }

            fn remote_wire_query(
                &self,
                peer: &MachineCard,
                _req: &VersionedWireQuery,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                match peer.id.as_str() {
                    "peer-a" => Ok(Self::pools_resp(18)),
                    "peer-b" => Ok(Self::pools_resp(6)),
                    "peer-e" => Err((FleetFailureKind::Timeout, "refresh timed out".into())),
                    "peer-f" => {
                        self.unverified_queries.fetch_add(1, Ordering::SeqCst);
                        Ok(Self::pools_resp(22))
                    }
                    other => Err((FleetFailureKind::Unreachable, format!("unexpected {other}"))),
                }
            }

            fn peer_last_observed_ms(&self, peer: &MachineCard) -> Option<u64> {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);
                if peer.id == "peer-e" {
                    Some(now.saturating_sub(300_000))
                } else {
                    Some(now.saturating_sub(1_000))
                }
            }
        }

        let unverified_queries = Arc::new(AtomicUsize::new(0));
        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(DemoWorkloadFleet {
                unverified_queries: Arc::clone(&unverified_queries),
            }),
        ));
        // Strictly read-only daemon mode: workload recommendation MUST remain allowed!
        let srv = spawn_server(engine, ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        }).await;

        // 1. GET /api/lan/suitable
        let get_res = http_request(
            srv.addr,
            "GET",
            "/api/lan/suitable?profile=inference&vram=12GiB&ram=16GiB",
            &[],
            None,
        )
        .await;
        assert_eq!(get_res.status, 200, "body: {}", get_res.body);
        let get_resp: S2Response = serde_json::from_str(&get_res.body).unwrap();
        let get_report = match get_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        // 2. POST /api/exec {"cmd":"lan/all suitable inference vram=12GiB ram=16GiB"}
        let exec_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(r#"{"cmd":"lan/all suitable inference vram=12GiB ram=16GiB"}"#),
        )
        .await;
        assert_eq!(exec_res.status, 200, "body: {}", exec_res.body);
        let exec_resp: S2Response = serde_json::from_str(&exec_res.body).unwrap();
        let exec_report = match exec_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        // 3. POST /mcp (s2_exec)
        let mcp_body = json!({
            "jsonrpc": "2.0",
            "id": 55,
            "method": "tools/call",
            "params": {
                "name": "s2_exec",
                "arguments": { "cmd": "lan/all suitable inference vram=12GiB ram=16GiB" }
            }
        })
        .to_string();
        let mcp_res = http_request(
            srv.addr,
            "POST",
            "/mcp",
            &[("Content-Type", "application/json")],
            Some(&mcp_body),
        )
        .await;
        assert_eq!(mcp_res.status, 200, "body: {}", mcp_res.body);
        let mcp_env: Value = serde_json::from_str(&mcp_res.body).unwrap();
        assert_eq!(mcp_env["result"]["isError"], false);
        let mcp_text = mcp_env["result"]["content"][0]["text"].as_str().unwrap();
        let mcp_resp: S2Response = serde_json::from_str(mcp_text).unwrap();
        let mcp_report = match mcp_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        // All 3 surfaces agree identically!
        assert!(get_report.read_only);
        assert_eq!(get_report.recommended_host.as_deref(), Some("peer-a"));
        assert_eq!(exec_report.recommended_host, get_report.recommended_host);
        assert_eq!(mcp_report.recommended_host, get_report.recommended_host);

        let proj = |r: &s2_spec::WorkloadRecommendationReport| {
            r.candidates
                .iter()
                .map(|c| (c.host.clone(), c.decision, c.reason_codes.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(proj(&get_report), proj(&exec_report));
        assert_eq!(proj(&get_report), proj(&mcp_report));
        assert_eq!(
            proj(&get_report),
            vec![
                (
                    "peer-a".into(),
                    WorkloadDecision::Recommend,
                    vec![WorkloadReasonCode::EligibleBestCandidate],
                ),
                (
                    "peer-b".into(),
                    WorkloadDecision::Busy,
                    vec![WorkloadReasonCode::VramCurrentlyBusy],
                ),
                (
                    "peer-d".into(),
                    WorkloadDecision::Unsupported,
                    vec![WorkloadReasonCode::NoCompatibleAccelerator],
                ),
                (
                    "peer-e".into(),
                    WorkloadDecision::Unknown,
                    vec![WorkloadReasonCode::EvidenceStaleRefreshTimedOut],
                ),
                (
                    "peer-f".into(),
                    WorkloadDecision::Excluded,
                    vec![WorkloadReasonCode::TrustPolicyUnverified],
                ),
            ]
        );
        assert_eq!(unverified_queries.load(Ordering::SeqCst), 0);

        // Endpoint directory advertises GET /api/lan/suitable
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"].get("GET /api/lan/suitable").is_some());
    }

    #[tokio::test]
    async fn web_console_get_formats_sse_watch_and_local_privacy_ring() {
        let srv = spawn_fixture_server().await;

        // 0. Endpoint map advertises console GET + SSE watch
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(manifest["endpoints"].get("GET /api/this/ns/console").is_some());
        assert!(manifest["endpoints"].get("GET /api/watch/console").is_some());

        // 1. Default JSON read on GET /api/this/ns/console
        let json_res = http_request(srv.addr, "GET", "/api/this/ns/console", &[], None).await;
        assert_eq!(json_res.status, 200, "body: {}", json_res.body);
        let json_val: Value = serde_json::from_str(&json_res.body).unwrap();
        assert_eq!(json_val["kind"], "property");
        assert_eq!(json_val["sensitivity"], "secret");
        assert_eq!(json_val["namespace"], "system.console");
        assert_eq!(json_val["value"]["type"], "console_screen");
        assert_eq!(json_val["value"]["id"], "tty1");

        // 2. Accept: text/plain -> raw plain UTF-8 text + Cache-Control: no-store
        let plain_res = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/console",
            &[("Accept", "text/plain")],
            None,
        )
        .await;
        assert_eq!(plain_res.status, 200, "body: {}", plain_res.body);
        assert!(
            plain_res
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.starts_with("text/plain")),
            "headers: {:?}",
            plain_res.headers
        );
        assert_eq!(
            plain_res.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert!(plain_res.body.contains("node-zero login:"));
        assert!(!plain_res.body.contains("\x1b["));

        // 3. Accept: text/x-ansi -> raw ANSI text + Cache-Control: no-store
        let ansi_res = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/console",
            &[("Accept", "text/x-ansi")],
            None,
        )
        .await;
        assert_eq!(ansi_res.status, 200, "body: {}", ansi_res.body);
        assert!(
            ansi_res
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.starts_with("text/x-ansi")),
            "headers: {:?}",
            ansi_res.headers
        );
        assert_eq!(
            ansi_res.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert!(ansi_res.body.contains("\x1b[92;40m"));

        // 4. Accept: image/png -> raw PNG bytes with valid PNG magic + Cache-Control: no-store
        let png_res = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/console",
            &[("Accept", "image/png")],
            None,
        )
        .await;
        assert_eq!(png_res.status, 200);
        assert_eq!(
            png_res.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert_eq!(
            png_res.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert!(
            png_res
                .body_bytes
                .starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "expected valid PNG magic header"
        );

        // 5. ?mime=image/png&format=raw also streams raw PNG
        let query_png = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/console?mime=image/png&format=raw",
            &[],
            None,
        )
        .await;
        assert_eq!(query_png.status, 200);
        assert_eq!(
            query_png.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert!(
            query_png
                .body_bytes
                .starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        );

        // 6. Slash-keyed VT and LinqR console.vts collection
        let tty2_res = http_request(srv.addr, "GET", "/api/this/ns/console/tty2", &[], None).await;
        assert_eq!(tty2_res.status, 200, "body: {}", tty2_res.body);
        let tty2_val: Value = serde_json::from_str(&tty2_res.body).unwrap();
        assert_eq!(tty2_val["value"]["id"], "tty2");

        let vts_res = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/console.vts?q=where%20active=true",
            &[],
            None,
        )
        .await;
        assert_eq!(vts_res.status, 200, "body: {}", vts_res.body);
        let vts_val: Value = serde_json::from_str(&vts_res.body).unwrap();
        assert_eq!(vts_val["count"], 1);
        assert_eq!(vts_val["rows"][0]["id"], "tty1");

        // 7. GET /api/watch/console SSE stream emits `event: console_diff`
        let sse_res = http_request(
            srv.addr,
            "GET",
            "/api/watch/console?every=100ms&within=250ms",
            &[],
            None,
        )
        .await;
        assert_eq!(sse_res.status, 200, "body: {}", sse_res.body);
        assert!(
            sse_res
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.contains("text/event-stream")),
            "headers: {:?}",
            sse_res.headers
        );
        assert!(
            sse_res.body.contains("event: console_diff"),
            "expected console_diff SSE event:\n{}",
            sse_res.body
        );
        assert!(sse_res.body.contains("\"full\":true"));
        assert!(sse_res.body.contains("\"id\":\"tty1\""));
        assert!(sse_res.body.contains("event: done"));

        // 8. GET /api/watch/console/tty2 SSE stream targets tty2
        let sse_tty2 = http_request(
            srv.addr,
            "GET",
            "/api/watch/console/tty2?every=100ms&within=250ms",
            &[],
            None,
        )
        .await;
        assert_eq!(sse_tty2.status, 200, "body: {}", sse_tty2.body);
        assert!(sse_tty2.body.contains("event: console_diff"));
        assert!(sse_tty2.body.contains("\"id\":\"tty2\""));

        // 9. Remote LAN caller (`X-Forwarded-For`) gets 403 policy_denied on BOTH read and watch!
        for path in [
            "/api/this/ns/console",
            "/api/this/ns/console/tty1",
            "/api/watch/console",
            "/api/watch/console/tty1",
        ] {
            let denied = http_request(
                srv.addr,
                "GET",
                path,
                &[("X-Forwarded-For", "192.168.1.55")],
                None,
            )
            .await;
            assert_eq!(
                denied.status, 403,
                "expected 403 policy_denied for remote LAN caller on `{path}`, got {} ({})",
                denied.status, denied.body
            );
            let err_val: Value = serde_json::from_str(&denied.body).unwrap();
            assert_eq!(err_val["kind"], "policy_denied");
        }
    }

    #[tokio::test]
    async fn fleet_wall_tile_endpoint_returns_pixel_console_telemetry_and_enforces_local_policy() {
        use s2_engine::FleetProvider;
        use s2_spec::{
            CardHealth, CardMode, CardTrust, ConsoleScreen, CoverageState, MachineCard,
            NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceSensitivity,
            NamespaceValue,
        };

        struct WallTestFleet;

        impl WallTestFleet {
            fn peer_card(
                id: &str,
                trust: CardTrust,
                https_url: &str,
                gpu: &str,
                vram_mb: u64,
            ) -> MachineCard {
                MachineCard {
                    id: id.into(),
                    address: "10.0.0.42".into(),
                    port: 7420,
                    os: "linux".into(),
                    distro: "Ubuntu 24.04".into(),
                    arch: "x86_64".into(),
                    init: "systemd".into(),
                    mode: CardMode::Rw,
                    cpu_brand: "Test CPU".into(),
                    cpu_cores: 8,
                    cpu_threads: 16,
                    dram_mb: 32768,
                    gpu: gpu.into(),
                    vram_mb,
                    storage_gb: 512,
                    storage_buses: "nvme".into(),
                    caps: "memory,display,console".into(),
                    health: CardHealth::Ok,
                    anomalies: 0,
                    coverage: CoverageState::Available,
                    trust,
                    https_url: https_url.into(),
                }
            }
        }

        impl FleetProvider for WallTestFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(vec![
                    Self::peer_card(
                        "peer-gui",
                        CardTrust::Verified,
                        "https://s2.peer-gui.internal",
                        "RTX 4090",
                        24576,
                    ),
                    Self::peer_card(
                        "peer-tty",
                        CardTrust::Verified,
                        "https://s2.peer-tty.internal",
                        "none",
                        0,
                    ),
                    Self::peer_card("peer-locked", CardTrust::Ambient, "", "none", 0),
                ])
            }

            fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
                match (peer.id.as_str(), cmd) {
                    ("peer-gui", "display.monitors") => Ok(S2Response::QueryResult {
                        domain: "system.display.monitors".into(),
                        archetype: "display_monitors".into(),
                        count: 1,
                        total_unfiltered: 1,
                        rows: vec![json!({"id": "mon-1", "width": 1920, "height": 1080})],
                        details: false,
                        applied_wire_query: WireQuery::default(),
                    }),
                    ("peer-tty", "display.monitors") => Ok(S2Response::QueryResult {
                        domain: "system.display.monitors".into(),
                        archetype: "display_monitors".into(),
                        count: 0,
                        total_unfiltered: 0,
                        rows: Vec::new(),
                        details: false,
                        applied_wire_query: WireQuery::default(),
                    }),
                    ("peer-tty", "console") => Ok(S2Response::NamespaceRead(NamespaceReadReport {
                        namespace: "system.console".into(),
                        kind: NamespaceKind::Property,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Secret,
                        backend: "linux-vcsa".into(),
                        value: NamespaceValue::ConsoleScreen(ConsoleScreen {
                            id: "tty1".into(),
                            index: 1,
                            active: true,
                            cols: 80,
                            rows: 25,
                            cursor_x: 10,
                            cursor_y: 1,
                            unicode: true,
                            has_color: false,
                            lines: vec![
                                "Ubuntu 24.04 LTS peer-tty tty1".into(),
                                "peer-tty login: ".into(),
                            ],
                            ansi_lines: Vec::new(),
                            observed_at_ms: 1_700_000_000_000,
                        }),
                    })),
                    ("peer-locked", "console") => Err(S2Error::PolicyDenied(Box::new(
                        PolicyDenial {
                            namespace: "system.console".into(),
                            verb: "read".into(),
                            required_ring: "local".into(),
                            caller_ring: "lan".into(),
                            message: "console is local-only".into(),
                            hint: "grant mesh read".into(),
                        },
                    ))),
                    _ => Err(S2Error::Adapter("unsupported remote command".into())),
                }
            }
        }

        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(WallTestFleet),
        ));
        let srv = spawn_server(engine, ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        }).await;

        // 0. Endpoint directory advertises GET /api/lan/{target}/tile
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert!(
            manifest["endpoints"]
                .get("GET /api/lan/{target}/tile")
                .is_some()
        );

        // 1. Loopback GET /api/lan/this/tile -> 200, Cache-Control: no-store, kind: "pixel" with valid base64 data URL
        let local_res = http_request(srv.addr, "GET", "/api/lan/this/tile", &[], None).await;
        assert_eq!(local_res.status, 200, "body: {}", local_res.body);
        assert_eq!(
            local_res.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let local_val: Value = serde_json::from_str(&local_res.body).unwrap();
        assert_eq!(local_val["kind"], "pixel");
        let data_url = local_val["image_data_url"]
            .as_str()
            .expect("expected image_data_url on local pixel tile");
        assert!(
            data_url.starts_with("data:image/") && data_url.contains(";base64,"),
            "unexpected image_data_url prefix: {data_url}"
        );
        let b64_payload = data_url.split_once(";base64,").unwrap().1;
        assert!(
            !b64_payload.is_empty() && b64_payload.len().is_multiple_of(4),
            "expected valid padded RFC-4648 base64 payload"
        );
        assert!(local_val.get("console").is_none());

        // 2. Remote X-Forwarded-For LAN caller hitting GET /api/lan/this/tile MUST NOT leak pixel or console data
        let remote_local = http_request(
            srv.addr,
            "GET",
            "/api/lan/this/tile",
            &[("X-Forwarded-For", "192.168.1.99")],
            None,
        )
        .await;
        assert_eq!(remote_local.status, 200, "body: {}", remote_local.body);
        assert_eq!(
            remote_local.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        let remote_local_val: Value = serde_json::from_str(&remote_local.body).unwrap();
        assert_eq!(remote_local_val["kind"], "telemetry");
        assert!(remote_local_val.get("image_data_url").is_none());
        assert!(remote_local_val.get("image_url").is_none());
        assert!(remote_local_val.get("console").is_none());
        let reason = remote_local_val["fallback_reason"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            reason.contains("policy_denied") && reason.contains("local"),
            "expected local-only policy_denied fallback_reason, got: {reason}"
        );

        // 3. Verified remote peer with monitors -> pixel tile with verified HTTPS image_url
        let gui_res = http_request(srv.addr, "GET", "/api/lan/peer-gui/tile", &[], None).await;
        assert_eq!(gui_res.status, 200, "body: {}", gui_res.body);
        let gui_val: Value = serde_json::from_str(&gui_res.body).unwrap();
        assert_eq!(gui_val["kind"], "pixel");
        assert_eq!(
            gui_val["image_url"].as_str(),
            Some("https://s2.peer-gui.internal/api/this/ns/display.preview?format=raw")
        );

        // 4. Verified headless remote peer -> live text-mode console tile
        let tty_res = http_request(srv.addr, "GET", "/api/lan/peer-tty/tile", &[], None).await;
        assert_eq!(tty_res.status, 200, "body: {}", tty_res.body);
        let tty_val: Value = serde_json::from_str(&tty_res.body).unwrap();
        assert_eq!(tty_val["kind"], "console");
        assert_eq!(tty_val["console"]["id"], "tty1");
        assert_eq!(tty_val["console"]["lines"][1], "peer-tty login: ");

        // 5. Locked remote peer -> honest telemetry fallback with policy_denied reason
        let locked_res =
            http_request(srv.addr, "GET", "/api/lan/peer-locked/tile", &[], None).await;
        assert_eq!(locked_res.status, 200, "body: {}", locked_res.body);
        let locked_val: Value = serde_json::from_str(&locked_res.body).unwrap();
        assert_eq!(locked_val["kind"], "telemetry");
        assert!(
            locked_val["fallback_reason"]
                .as_str()
                .unwrap_or_default()
                .contains("policy_denied")
        );

        // 6. Remote LAN caller attempting to proxy peer-tty gets telemetry-only policy_denied
        let lan_proxy = http_request(
            srv.addr,
            "GET",
            "/api/lan/peer-tty/tile",
            &[("X-Forwarded-For", "192.168.1.99")],
            None,
        )
        .await;
        assert_eq!(lan_proxy.status, 200, "body: {}", lan_proxy.body);
        let lan_proxy_val: Value = serde_json::from_str(&lan_proxy.body).unwrap();
        assert_eq!(lan_proxy_val["kind"], "telemetry");
        assert!(lan_proxy_val.get("console").is_none());

        // 7. Unknown peer -> 404 not_found
        let missing_res =
            http_request(srv.addr, "GET", "/api/lan/no-such-host/tile", &[], None).await;
        assert_eq!(missing_res.status, 404, "body: {}", missing_res.body);
        let missing_val: Value = serde_json::from_str(&missing_res.body).unwrap();
        assert_eq!(missing_val["kind"], "not_found");

        // 8. Guardrail: zero `.innerHTML` usage in embedded Web Console JS
        assert!(
            !APP_JS.contains(".innerHTML"),
            "crates/s2-web/ui/app.js must never use .innerHTML"
        );
    }

    #[test]
    fn web_ui_console_renderer_presets_and_zero_innerhtml_invariants() {
        // 1. Strict safety guardrails: zero `.innerHTML` and zero external CDN links in UI assets
        assert!(!APP_JS.contains(".innerHTML"));
        assert!(!INDEX_HTML.contains(".innerHTML"));
        assert!(!INDEX_HTML.contains("cdn."));
        assert!(!INDEX_HTML.contains("unpkg.com"));
        assert!(!INDEX_HTML.contains("jsdelivr.net"));

        // 2. HTML presets, watch option, and 6-channel Live aggregate label
        assert!(INDEX_HTML.contains("data-cmd=\"console\""));
        assert!(INDEX_HTML.contains("data-cmd=\"console.vts\""));
        assert!(INDEX_HTML.contains("<option value=\"console\">console</option>"));
        assert!(INDEX_HTML.contains("0 / 6 active"));

        // 3. CSS terminal, toolbar, statusbar, cursor, and 16-color VGA ANSI classes
        for cls in [
            ".console-terminal",
            ".console-toolbar",
            ".console-statusbar",
            ".console-cursor",
            ".ansi-bold",
            ".ansi-fg-30",
            ".ansi-fg-37",
            ".ansi-fg-90",
            ".ansi-fg-97",
            ".ansi-bg-40",
            ".ansi-bg-47",
            ".ansi-bg-100",
            ".ansi-bg-107",
        ] {
            assert!(
                STYLES_CSS.contains(cls),
                "styles.css missing required console class `{cls}`"
            );
        }

        // 4. JS pure-DOM ANSI renderer, diff patcher, Live 6th panel, Cards lens, and Workbench watch
        for sym in [
            "function renderAnsiConsoleTerminal(",
            "function applyConsoleDiff(",
            "function buildLiveConsolePanel(",
            "function renderConsoleSublens(",
            "function stopCardsConsoleStream(",
            "console_screen",
            "console_diff",
            "priv-tty-console",
            "/api/watch/console",
            "/api/this/ns/console.vts",
            "mime=image/png&format=raw",
        ] {
            assert!(
                APP_JS.contains(sym),
                "app.js missing required console symbol/endpoint `{sym}`"
            );
        }
    }

    #[tokio::test]
    async fn runtime_safety_lock_toggles_localhost_only_and_never_overrides_forced_read_only() {
        // 1. Live server starting with runtime safety lock engaged (read_only=false, initial_locked=true)
        let srv = spawn_fleet_server(ServeOptions {
            read_only: false,
            initial_locked: true,
        })
        .await;

        // Manifest reports mode="ro", read_only_clamp=false, locked=true, effective_read_only=true
        let root_res = http_request(
            srv.addr,
            "GET",
            "/",
            &[("Accept", "application/json")],
            None,
        )
        .await;
        assert_eq!(root_res.status, 200);
        let manifest: Value = serde_json::from_str(&root_res.body).unwrap();
        assert_eq!(manifest["mode"], "ro");
        assert_eq!(manifest["read_only_clamp"], false);
        assert_eq!(manifest["locked"], true);
        assert_eq!(manifest["effective_read_only"], true);

        // Live mutation blocked with 403 kind="locked"
        let stop_body = json!({"cmd": "service Spooler stop"}).to_string();
        let locked_mut = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&stop_body),
        )
        .await;
        assert_eq!(locked_mut.status, 403, "body: {}", locked_mut.body);
        let locked_v: Value = serde_json::from_str(&locked_mut.body).unwrap();
        assert_eq!(locked_v["kind"], "locked");

        // --dry-run preview remains permitted while locked
        let dry_body = json!({"cmd": "service Spooler stop --dry-run"}).to_string();
        let dry_res = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&dry_body),
        )
        .await;
        assert_eq!(dry_res.status, 200, "body: {}", dry_res.body);
        let dry_v: Value = serde_json::from_str(&dry_res.body).unwrap();
        assert_eq!(dry_v["kind"], "mutation");
        assert_eq!(dry_v["dry_run"], true);

        // Remote LAN caller cannot toggle safety lock (403 policy_denied)
        let remote_unlock = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            Some(r#"{"locked":false}"#),
        )
        .await;
        assert_eq!(remote_unlock.status, 403, "body: {}", remote_unlock.body);
        let remote_v: Value = serde_json::from_str(&remote_unlock.body).unwrap();
        assert_eq!(remote_v["kind"], "policy_denied");

        // Localhost unlock succeeds and flips locked=false, effective_read_only=false
        let local_unlock = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"locked":false}"#),
        )
        .await;
        assert_eq!(local_unlock.status, 200, "body: {}", local_unlock.body);
        let unlock_v: Value = serde_json::from_str(&local_unlock.body).unwrap();
        assert_eq!(unlock_v["locked"], false);
        assert_eq!(unlock_v["effective_read_only"], false);
        assert_eq!(unlock_v["read_only_clamp"], false);

        // Live mutation now succeeds
        let live_mut = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&stop_body),
        )
        .await;
        assert_eq!(live_mut.status, 200, "body: {}", live_mut.body);

        // Re-engaging safety lock from localhost blocks mutations again
        let local_relock = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"locked":true}"#),
        )
        .await;
        assert_eq!(local_relock.status, 200, "body: {}", local_relock.body);
        let relock_v: Value = serde_json::from_str(&local_relock.body).unwrap();
        assert_eq!(relock_v["locked"], true);
        assert_eq!(relock_v["effective_read_only"], true);

        let blocked_again = http_request(
            srv.addr,
            "POST",
            "/api/exec",
            &[("Content-Type", "application/json")],
            Some(&stop_body),
        )
        .await;
        assert_eq!(blocked_again.status, 403, "body: {}", blocked_again.body);
        let blocked_v: Value = serde_json::from_str(&blocked_again.body).unwrap();
        assert_eq!(blocked_v["kind"], "locked");

        // 2. Forced --read-only server NEVER permits unlocking from localhost
        let ro_srv = spawn_fleet_server(ServeOptions {
            read_only: true,
            initial_locked: false,
        })
        .await;

        let ro_unlock = http_request(
            ro_srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"locked":false}"#),
        )
        .await;
        assert_eq!(ro_unlock.status, 403, "body: {}", ro_unlock.body);
        let ro_unlock_v: Value = serde_json::from_str(&ro_unlock.body).unwrap();
        assert_eq!(ro_unlock_v["kind"], "read_only");
    }

    #[tokio::test]
    async fn operator_lifecycle_namespaces_and_power_reboot_safety_gates() {
        // 1. Read-only operator namespaces return structured Subtree payloads
        let srv = spawn_server(
            Arc::new(S2Engine::new(Arc::new(FixtureAdapter))),
            ServeOptions {
                read_only: false,
                initial_locked: true,
            },
        )
        .await;

        let power_res = http_request(srv.addr, "GET", "/api/this/ns/system.power", &[], None).await;
        assert_eq!(power_res.status, 200, "body: {}", power_res.body);
        let power_v: Value = serde_json::from_str(&power_res.body).unwrap();
        assert_eq!(power_v["kind"], "subtree");
        assert_eq!(power_v["namespace"], "system.power");
        assert_eq!(power_v["value"]["entries"]["reboot_required"], true);
        assert_eq!(power_v["value"]["entries"]["supports_suspend"], true);
        assert!(power_v["value"]["entries"]["wol_nics"].is_array());

        let sess_res =
            http_request(srv.addr, "GET", "/api/this/ns/system.session.uptime", &[], None).await;
        assert_eq!(sess_res.status, 200, "body: {}", sess_res.body);
        let sess_v: Value = serde_json::from_str(&sess_res.body).unwrap();
        assert_eq!(sess_v["kind"], "property");
        assert_eq!(sess_v["namespace"], "system.session.uptime");
        assert_eq!(sess_v["value"]["entries"]["active"], true);
        assert_eq!(sess_v["value"]["entries"]["uptime_secs"], 3720);

        let sub_res =
            http_request(srv.addr, "GET", "/api/this/ns/system.substrate", &[], None).await;
        assert_eq!(sub_res.status, 200, "body: {}", sub_res.body);
        let sub_v: Value = serde_json::from_str(&sub_res.body).unwrap();
        assert_eq!(sub_v["kind"], "subtree");
        assert_eq!(sub_v["namespace"], "system.substrate");
        assert!(sub_v["value"]["entries"]["pid"].as_u64().unwrap_or(0) > 0);
        assert!(sub_v["value"]["entries"]["version"].is_string());

        // 2. POST /api/this/ns/system.power.reboot: dry_run works while locked
        let dry_reboot = http_request(
            srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &[("Content-Type", "application/json")],
            Some(r#"{"dry_run":true}"#),
        )
        .await;
        assert_eq!(dry_reboot.status, 200, "body: {}", dry_reboot.body);
        let dry_v: Value = serde_json::from_str(&dry_reboot.body).unwrap();
        assert_eq!(dry_v["kind"], "namespace_receipt");
        assert_eq!(dry_v["namespace"], "system.power.reboot");
        assert_eq!(dry_v["dry_run"], true);
        assert_eq!(dry_v["outcome"], "planned_dry_run");

        // 3. Live reboot is blocked while locked
        let locked_reboot = http_request(
            srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &[("Content-Type", "application/json")],
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(locked_reboot.status, 403, "body: {}", locked_reboot.body);
        let locked_v: Value = serde_json::from_str(&locked_reboot.body).unwrap();
        assert_eq!(locked_v["kind"], "locked");

        // 4. Unlock locally -> live reboot succeeds
        let unlock = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"locked":false}"#),
        )
        .await;
        assert_eq!(unlock.status, 200, "body: {}", unlock.body);

        let live_reboot = http_request(
            srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &[("Content-Type", "application/json")],
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(live_reboot.status, 200, "body: {}", live_reboot.body);
        let live_v: Value = serde_json::from_str(&live_reboot.body).unwrap();
        assert_eq!(live_v["kind"], "namespace_receipt");
        assert_eq!(live_v["namespace"], "system.power.reboot");
        assert_eq!(live_v["dry_run"], false);
        assert_eq!(live_v["outcome"], "applied");

        // 5. Forced --read-only allows dry_run but blocks live reboot
        let ro_srv = spawn_server(
            Arc::new(S2Engine::new(Arc::new(FixtureAdapter))),
            ServeOptions {
                read_only: true,
                initial_locked: false,
            },
        )
        .await;

        let ro_dry = http_request(
            ro_srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &[("Content-Type", "application/json")],
            Some(r#"{"dry_run":true}"#),
        )
        .await;
        assert_eq!(ro_dry.status, 200, "body: {}", ro_dry.body);

        let ro_live = http_request(
            ro_srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &[("Content-Type", "application/json")],
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(ro_live.status, 403, "body: {}", ro_live.body);
        let ro_live_v: Value = serde_json::from_str(&ro_live.body).unwrap();
        assert_eq!(ro_live_v["kind"], "read_only");
    }

    struct MockWolAndMeshFleetProvider {
        koi: KoiSpaceSummary,
    }

    impl s2_engine::FleetProvider for MockWolAndMeshFleetProvider {
        fn discover_cards(&self) -> Result<Vec<s2_spec::MachineCard>, S2Error> {
            let mut cards = FixtureFleetProvider::sample_cards();
            if let Some(mut peer) = cards.first().cloned() {
                peer.id = "peer-wol".into();
                peer.address = "10.42.0.77".into();
                peer.port = 7722;
                cards.push(peer);
            }
            Ok(cards)
        }

        fn remote_exec(
            &self,
            peer: &s2_spec::MachineCard,
            cmd: &str,
        ) -> Result<S2Response, S2Error> {
            if peer.id == "peer-wol" && cmd.trim().eq_ignore_ascii_case("get power") {
                let mut entries = BTreeMap::new();
                entries.insert("reboot_required".into(), json!(false));
                entries.insert(
                    "wol_nics".into(),
                    json!([
                        {
                            "interface": "enp3s0",
                            "mac": "11:22:33:44:55:66",
                            "ipv4_broadcast": "10.42.0.255",
                            "wol_capable": true,
                            "wol_enabled": true
                        }
                    ]),
                );
                return Ok(S2Response::NamespaceRead(s2_spec::NamespaceReadReport {
                    namespace: "system.power".into(),
                    kind: s2_spec::NamespaceKind::Subtree,
                    access: s2_spec::NamespaceAccess::Ro,
                    sensitivity: s2_spec::NamespaceSensitivity::Public,
                    backend: "mock/linux-power".into(),
                    value: NamespaceValue::Subtree { entries },
                }));
            }
            FixtureFleetProvider.remote_exec(peer, cmd)
        }

        fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
            Some(self.koi.clone())
        }
    }

    #[tokio::test]
    async fn lan_wol_cache_wake_endpoint_and_opportunistic_learning() {
        let provider = MockWolAndMeshFleetProvider {
            koi: KoiSpaceSummary::default(),
        };
        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(provider),
        ));
        let srv = spawn_server(
            engine,
            ServeOptions {
                read_only: false,
                initial_locked: true,
            },
        )
        .await;

        // 1. GET /api/lan/wol opportunistically seeds this host's own NIC (`node-zero`)
        let wol_res = http_request(srv.addr, "GET", "/api/lan/wol", &[], None).await;
        assert_eq!(wol_res.status, 200, "body: {}", wol_res.body);
        let wol_v: Value = serde_json::from_str(&wol_res.body).unwrap();
        assert_eq!(wol_v["kind"], "wol_cache");
        let entries = wol_v["entries"].as_array().expect("entries array");
        assert!(
            entries
                .iter()
                .any(|e| e["hostname"] == "node-zero" && e["mac"] == "aa:bb:cc:dd:ee:01"),
            "expected node-zero seeded in wol_cache: {entries:?}"
        );

        // 2. POST /api/lan/node-zero/wake dry-run works even while locked
        let dry_wake = http_request(
            srv.addr,
            "POST",
            "/api/lan/node-zero/wake",
            &[("Content-Type", "application/json")],
            Some(r#"{"dry_run":true}"#),
        )
        .await;
        assert_eq!(dry_wake.status, 200, "body: {}", dry_wake.body);
        let dry_v: Value = serde_json::from_str(&dry_wake.body).unwrap();
        assert_eq!(dry_v["kind"], "namespace_receipt");
        assert_eq!(dry_v["namespace"], "system.power.wake");
        assert_eq!(dry_v["dry_run"], true);
        assert_eq!(dry_v["outcome"], "planned_dry_run");
        assert_eq!(dry_v["current"]["mac"], "aa:bb:cc:dd:ee:01");

        // 3. Live wake is blocked when locked
        let locked_wake = http_request(
            srv.addr,
            "POST",
            "/api/lan/node-zero/wake",
            &[("Content-Type", "application/json")],
            Some(r#"{"dry_run":false}"#),
        )
        .await;
        assert_eq!(locked_wake.status, 403, "body: {}", locked_wake.body);
        let locked_v: Value = serde_json::from_str(&locked_wake.body).unwrap();
        assert_eq!(locked_v["kind"], "locked");

        // 4. Unverified LAN caller is rejected on live wake (403 policy_denied)
        let lan_wake = http_request(
            srv.addr,
            "POST",
            "/api/lan/node-zero/wake",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", "192.168.1.250"),
            ],
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(lan_wake.status, 403, "body: {}", lan_wake.body);
        let lan_v: Value = serde_json::from_str(&lan_wake.body).unwrap();
        assert_eq!(lan_v["kind"], "policy_denied");

        // 5. Opportunistic learning via POST /api/lan/peer-wol/exec {"cmd": "get power"}
        let peer_power = http_request(
            srv.addr,
            "POST",
            "/api/lan/peer-wol/exec",
            &[("Content-Type", "application/json")],
            Some(r#"{"cmd":"get power"}"#),
        )
        .await;
        assert_eq!(peer_power.status, 200, "body: {}", peer_power.body);

        let wol_after = http_request(srv.addr, "GET", "/api/lan/wol", &[], None).await;
        assert_eq!(wol_after.status, 200);
        let wol_after_v: Value = serde_json::from_str(&wol_after.body).unwrap();
        let after_entries = wol_after_v["entries"].as_array().expect("entries array");
        assert!(
            after_entries
                .iter()
                .any(|e| e["hostname"] == "peer-wol" && e["mac"] == "11:22:33:44:55:66"),
            "expected peer-wol learned from lan exec: {after_entries:?}"
        );

        let peer_dry_wake = http_request(
            srv.addr,
            "POST",
            "/api/lan/peer-wol/wake",
            &[("Content-Type", "application/json")],
            Some(r#"{"dry_run":true}"#),
        )
        .await;
        assert_eq!(peer_dry_wake.status, 200, "body: {}", peer_dry_wake.body);
        let peer_wake_v: Value = serde_json::from_str(&peer_dry_wake.body).unwrap();
        assert_eq!(peer_wake_v["current"]["mac"], "11:22:33:44:55:66");
    }

    #[tokio::test]
    async fn trusted_mesh_ops_posture_allows_mesh_reboot_and_rejects_lan() {
        let koi = KoiSpaceSummary {
            connected: true,
            space_name: "lab-mesh".into(),
            suffix: "mesh.internal".into(),
            verified_machines: vec!["10.42.0.50".into()],
            ..KoiSpaceSummary::default()
        };
        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(MockWolAndMeshFleetProvider { koi }),
        ));
        let srv = spawn_server(engine, ServeOptions::default()).await;

        let mesh_headers = [
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "10.42.0.50"),
        ];
        let lan_headers = [
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.168.1.250"),
        ];

        // 1. Under default `trusted_mesh`, remote Mesh caller is denied live reboot (run=local)
        let denied_before = http_request(
            srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &mesh_headers,
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(denied_before.status, 403, "body: {}", denied_before.body);
        let denied_v: Value = serde_json::from_str(&denied_before.body).unwrap();
        assert_eq!(denied_v["kind"], "policy_denied");
        assert_eq!(denied_v["caller_ring"], "mesh");
        assert_eq!(denied_v["required_ring"], "local");

        // 2. Switch posture to `trusted_mesh_ops` via PUT /api/policy (from localhost)
        let put_ops = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"posture":"trusted_mesh_ops"}"#),
        )
        .await;
        assert_eq!(put_ops.status, 200, "body: {}", put_ops.body);
        let put_v: Value = serde_json::from_str(&put_ops.body).unwrap();
        assert_eq!(put_v["policy"]["posture"], "trusted_mesh_ops");
        assert_eq!(put_v["policy"]["defaults"]["run"], "mesh");
        assert_eq!(put_v["policy"]["defaults"]["write"], "mesh");

        // Also verify `mesh_ops` alias is accepted cleanly
        let put_alias = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &[("Content-Type", "application/json")],
            Some(r#"{"posture":"mesh_ops"}"#),
        )
        .await;
        assert_eq!(put_alias.status, 200, "body: {}", put_alias.body);
        let alias_v: Value = serde_json::from_str(&put_alias.body).unwrap();
        assert_eq!(alias_v["policy"]["posture"], "trusted_mesh_ops");

        // 3. Verified remote Mesh caller can now execute live `system.power.reboot`
        let mesh_reboot = http_request(
            srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &mesh_headers,
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(mesh_reboot.status, 200, "body: {}", mesh_reboot.body);
        let mesh_v: Value = serde_json::from_str(&mesh_reboot.body).unwrap();
        assert_eq!(mesh_v["kind"], "namespace_receipt");
        assert_eq!(mesh_v["namespace"], "system.power.reboot");
        assert_eq!(mesh_v["dry_run"], false);
        assert_eq!(mesh_v["outcome"], "applied");

        // 4. Privacy rings remain strict (Mesh caller still cannot read local-only clipboard)
        let mesh_clip = http_request(
            srv.addr,
            "GET",
            "/api/this/ns/clipboard",
            &[("X-Forwarded-For", "10.42.0.50")],
            None,
        )
        .await;
        assert_eq!(mesh_clip.status, 403, "body: {}", mesh_clip.body);
        let clip_v: Value = serde_json::from_str(&mesh_clip.body).unwrap();
        assert_eq!(clip_v["kind"], "policy_denied");

        // 5. Unverified LAN caller is STILL hard-rejected (403) on live reboot and live wake
        let lan_reboot = http_request(
            srv.addr,
            "POST",
            "/api/this/ns/system.power.reboot",
            &lan_headers,
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(lan_reboot.status, 403, "body: {}", lan_reboot.body);
        let lan_reboot_v: Value = serde_json::from_str(&lan_reboot.body).unwrap();
        assert_eq!(lan_reboot_v["kind"], "policy_denied");
        assert_eq!(lan_reboot_v["caller_ring"], "lan");

        let lan_wake = http_request(
            srv.addr,
            "POST",
            "/api/lan/node-zero/wake",
            &lan_headers,
            Some(r#"{}"#),
        )
        .await;
        assert_eq!(lan_wake.status, 403, "body: {}", lan_wake.body);
        let lan_wake_v: Value = serde_json::from_str(&lan_wake.body).unwrap();
        assert_eq!(lan_wake_v["kind"], "policy_denied");
        assert_eq!(lan_wake_v["caller_ring"], "lan");
    }

    #[tokio::test]
    async fn unified_v1_s2_get_reads_streams_and_blocks_csrf_mutations() {
        let srv = spawn_fleet_server(ServeOptions::default()).await;

        // 0. Root manifest documents GET /api/v1/s2?c=<cmd> and POST /api/v1/s2
        let root = http_request(srv.addr, "GET", "/", &[], None).await;
        assert_eq!(root.status, 200);
        let manifest: Value = serde_json::from_str(&root.body).unwrap();
        assert!(
            manifest["endpoints"]["GET /api/v1/s2?c=<cmd>"].is_string(),
            "expected GET /api/v1/s2?c=<cmd> in endpoint_map"
        );
        assert!(
            manifest["endpoints"]["POST /api/v1/s2"].is_string(),
            "expected POST /api/v1/s2 in endpoint_map"
        );

        // 1. Missing/empty `c` -> 400 Bad Request with clear example
        let missing = http_request(srv.addr, "GET", "/api/v1/s2", &[], None).await;
        assert_eq!(missing.status, 400, "body: {}", missing.body);
        let missing_v: Value = serde_json::from_str(&missing.body).unwrap();
        assert_eq!(missing_v["kind"], "parse");
        assert!(
            missing_v["hint"]
                .as_str()
                .unwrap_or("")
                .contains("GET /api/v1/s2?c=card"),
            "unexpected hint: {missing_v}"
        );

        // 2. GET /api/v1/s2?c=card -> 200 JSON card
        let card = http_request(srv.addr, "GET", "/api/v1/s2?c=card", &[], None).await;
        assert_eq!(card.status, 200, "body: {}", card.body);
        let card_v: Value = serde_json::from_str(&card.body).unwrap();
        assert_eq!(card_v["kind"], "card");
        assert!(card_v["id"].is_string());

        // 3. GET /api/v1/s2?c=packages%20where%20name%20~%20open -> 200 JSON filtered packages
        let pkgs = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=packages%20where%20name%20~%20open",
            &[],
            None,
        )
        .await;
        assert_eq!(pkgs.status, 200, "body: {}", pkgs.body);
        let pkgs_v: Value = serde_json::from_str(&pkgs.body).unwrap();
        assert_eq!(pkgs_v["kind"], "query_result");
        assert_eq!(pkgs_v["domain"], "system.packages");
        let rows = pkgs_v["rows"].as_array().expect("rows array");
        assert!(!rows.is_empty(), "expected open* packages in fixture: {pkgs_v}");
        assert!(
            rows.iter()
                .all(|r| r["name"].as_str().unwrap_or("").to_ascii_lowercase().contains("open")),
            "expected all rows to match ~ open: {rows:?}"
        );

        // 4. GET /api/v1/s2?c=get%20update -> 200 JSON system.update
        let upd = http_request(srv.addr, "GET", "/api/v1/s2?c=get%20update", &[], None).await;
        assert_eq!(upd.status, 200, "body: {}", upd.body);
        let upd_v: Value = serde_json::from_str(&upd.body).unwrap();
        assert_eq!(upd_v["namespace"], "system.update");
        assert_eq!(upd_v["kind"], "subtree");

        // 5. GET /api/v1/s2?c=run%20update.run%20--dry-run -> 200 planned_dry_run
        let dry_upd = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=run%20update.run%20--dry-run",
            &[],
            None,
        )
        .await;
        assert_eq!(dry_upd.status, 200, "body: {}", dry_upd.body);
        let dry_upd_v: Value = serde_json::from_str(&dry_upd.body).unwrap();
        assert_eq!(dry_upd_v["kind"], "namespace_receipt");
        assert_eq!(dry_upd_v["namespace"], "system.update.run");
        assert_eq!(dry_upd_v["dry_run"], true);
        assert_eq!(dry_upd_v["outcome"], "planned_dry_run");

        // 6. Strict CSRF safety: live mutations rejected on GET with 405 Method Not Allowed
        let live_reboot = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=run%20power.reboot",
            &[],
            None,
        )
        .await;
        assert_eq!(live_reboot.status, 405, "body: {}", live_reboot.body);
        let live_reboot_v: Value = serde_json::from_str(&live_reboot.body).unwrap();
        assert_eq!(live_reboot_v["kind"], "method_not_allowed");
        assert!(
            live_reboot_v["hint"]
                .as_str()
                .unwrap_or("")
                .contains("POST /api/v1/s2"),
            "expected POST /api/v1/s2 hint: {live_reboot_v}"
        );

        let fleet_live_mut = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=fleet/all%20run%20power.reboot",
            &[],
            None,
        )
        .await;
        assert_eq!(fleet_live_mut.status, 405, "body: {}", fleet_live_mut.body);
        let fleet_mut_v: Value = serde_json::from_str(&fleet_live_mut.body).unwrap();
        assert_eq!(fleet_mut_v["kind"], "method_not_allowed");

        // 7. Raw binary image/blob negotiation via `as image/jpeg` and `Accept: image/*`, default JSON
        let preview_json = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=get%20display.preview",
            &[],
            None,
        )
        .await;
        assert_eq!(preview_json.status, 200, "body: {}", preview_json.body);
        let preview_v: Value = serde_json::from_str(&preview_json.body).unwrap();
        assert_eq!(preview_v["namespace"], "system.display.preview");
        assert_eq!(preview_v["kind"], "property");

        let preview_png = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=get%20display.preview%20as%20image/png",
            &[],
            None,
        )
        .await;
        assert_eq!(preview_png.status, 200);
        assert_eq!(
            preview_png.headers.get("content-type").map(String::as_str),
            Some("image/png")
        );
        assert!(
            preview_png
                .body_bytes
                .starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "expected raw PNG bytes"
        );

        let preview_jpeg = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=get%20display.preview%20as%20image/jpeg",
            &[],
            None,
        )
        .await;
        assert_eq!(preview_jpeg.status, 200);
        assert!(
            preview_jpeg
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.starts_with("image/")),
            "expected raw image/* content-type, got {:?}",
            preview_jpeg.headers.get("content-type")
        );
        assert!(
            preview_jpeg.body_bytes.starts_with(&[0xFF, 0xD8])
                || preview_jpeg
                    .body_bytes
                    .starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "expected raw encoded image bytes"
        );

        let preview_accept_img = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=get%20display.preview",
            &[("Accept", "image/*")],
            None,
        )
        .await;
        assert_eq!(preview_accept_img.status, 200);
        assert!(
            preview_accept_img
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.starts_with("image/")),
            "expected image/* content-type, got {:?}",
            preview_accept_img.headers.get("content-type")
        );
        assert!(!preview_accept_img.body_bytes.is_empty());

        // 8. Watch streaming via GET /api/v1/s2?c=watch%20update%20take%201 -> SSE
        let sse_v1 = http_request(
            srv.addr,
            "GET",
            "/api/v1/s2?c=watch%20update%20take%201",
            &[],
            None,
        )
        .await;
        assert_eq!(sse_v1.status, 200, "body: {}", sse_v1.body);
        assert!(
            sse_v1
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.starts_with("text/event-stream")),
            "expected text/event-stream, got {:?}",
            sse_v1.headers.get("content-type")
        );
        assert!(
            sse_v1.body.contains("event: snapshot"),
            "expected snapshot SSE event, got:\n{}",
            sse_v1.body
        );
        assert!(
            sse_v1.body.contains("system.update"),
            "expected system.update in SSE payload, got:\n{}",
            sse_v1.body
        );
        assert!(
            sse_v1.body.contains("event: done"),
            "expected done SSE event, got:\n{}",
            sse_v1.body
        );

        // 9. Verify legacy GET /api/watch/update?take=1 also streams valid SSE for system.update
        let sse_legacy = http_request(
            srv.addr,
            "GET",
            "/api/watch/update?take=1",
            &[],
            None,
        )
        .await;
        assert_eq!(sse_legacy.status, 200, "body: {}", sse_legacy.body);
        assert!(
            sse_legacy
                .headers
                .get("content-type")
                .is_some_and(|ct| ct.starts_with("text/event-stream")),
            "expected text/event-stream, got {:?}",
            sse_legacy.headers.get("content-type")
        );
        assert!(sse_legacy.body.contains("event: snapshot"));
        assert!(sse_legacy.body.contains("system.update"));
        assert!(sse_legacy.body.contains("event: done"));
    }

    #[tokio::test]
    async fn unified_v1_s2_post_executes_packages_updates_and_enforces_lock_and_policy() {
        let srv = spawn_fleet_server(ServeOptions {
            read_only: false,
            initial_locked: true,
        })
        .await;

        let json_ct = [("Content-Type", "application/json")];
        let lan_headers = [
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.168.1.250"),
        ];

        // 1. Live `run update.run scope=software` is blocked with 403 `locked` while locked
        let locked_run = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &json_ct,
            Some(r#"{"c":"run update.run scope=software"}"#),
        )
        .await;
        assert_eq!(locked_run.status, 403, "body: {}", locked_run.body);
        let locked_v: Value = serde_json::from_str(&locked_run.body).unwrap();
        assert_eq!(locked_v["kind"], "locked");

        // 2. Optional `dry_run: true` field allows preview while locked
        let dry_field = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &json_ct,
            Some(r#"{"c":"run update.run scope=software","dry_run":true}"#),
        )
        .await;
        assert_eq!(dry_field.status, 200, "body: {}", dry_field.body);
        let dry_v: Value = serde_json::from_str(&dry_field.body).unwrap();
        assert_eq!(dry_v["kind"], "namespace_receipt");
        assert_eq!(dry_v["namespace"], "system.update.run");
        assert_eq!(dry_v["dry_run"], true);
        assert_eq!(dry_v["outcome"], "planned_dry_run");

        // 3. Fleet dry-run command works via POST /api/v1/s2 even while locked
        let fleet_dry = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &json_ct,
            Some(r#"{"c":"fleet/all run update.run --dry-run"}"#),
        )
        .await;
        assert_eq!(fleet_dry.status, 200, "body: {}", fleet_dry.body);
        let fleet_v: Value = serde_json::from_str(&fleet_dry.body).unwrap();
        assert_eq!(fleet_v["kind"], "fleet_result");
        assert_eq!(fleet_v["target"], "all");

        // 4. `cmd` fallback field works for package queries
        let pkgs = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &json_ct,
            Some(r#"{"cmd":"packages where name ~ open"}"#),
        )
        .await;
        assert_eq!(pkgs.status, 200, "body: {}", pkgs.body);
        let pkgs_v: Value = serde_json::from_str(&pkgs.body).unwrap();
        assert_eq!(pkgs_v["kind"], "query_result");
        assert_eq!(pkgs_v["domain"], "system.packages");

        // 5. Unverified LAN caller is blocked with 403 `policy_denied`
        let lan_before = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &lan_headers,
            Some(r#"{"c":"run update.run scope=software"}"#),
        )
        .await;
        assert_eq!(lan_before.status, 403, "body: {}", lan_before.body);
        let lan_before_v: Value = serde_json::from_str(&lan_before.body).unwrap();
        assert_eq!(lan_before_v["kind"], "policy_denied");
        assert_eq!(lan_before_v["caller_ring"], "lan");

        // 6. Unlock locally via PUT /api/policy -> localhost live `run update.run scope=software` succeeds
        let unlock = http_request(
            srv.addr,
            "PUT",
            "/api/policy",
            &json_ct,
            Some(r#"{"locked":false}"#),
        )
        .await;
        assert_eq!(unlock.status, 200, "body: {}", unlock.body);

        let live_run = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &json_ct,
            Some(r#"{"c":"run update.run scope=software"}"#),
        )
        .await;
        assert_eq!(live_run.status, 200, "body: {}", live_run.body);
        let live_v: Value = serde_json::from_str(&live_run.body).unwrap();
        assert_eq!(live_v["kind"], "namespace_receipt");
        assert_eq!(live_v["namespace"], "system.update.run");
        assert_eq!(live_v["dry_run"], false);

        // 7. Unverified LAN caller is STILL blocked 403 `policy_denied` even when unlocked
        let lan_after = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &lan_headers,
            Some(r#"{"c":"run update.run scope=software"}"#),
        )
        .await;
        assert_eq!(lan_after.status, 403, "body: {}", lan_after.body);
        let lan_after_v: Value = serde_json::from_str(&lan_after.body).unwrap();
        assert_eq!(lan_after_v["kind"], "policy_denied");
        assert_eq!(lan_after_v["caller_ring"], "lan");
    }
}
