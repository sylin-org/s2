#![forbid(unsafe_code)]

use axum::Json;
use axum::extract::{Path, Query, State, rejection::JsonRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use linqr_wire::WireQuery;
use s2_engine::{
    S2Command, S2Engine, S2Error, S2Response, WatchSpec, parse_command_str,
    parse_domain_query_str, parse_duration, parse_watch_query_str,
};
use s2_spec::{CanonicalDomain, StreamEventKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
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
}

#[derive(Clone)]
struct AppState {
    engine: Arc<S2Engine>,
    opts: ServeOptions,
}

/// Builds the Axum router serving the self-describing Web Console, REST API, and SSE Watch streams
/// using default [`ServeOptions`].
pub fn build_router(engine: Arc<S2Engine>) -> axum::Router {
    build_router_with_options(engine, ServeOptions::default())
}

/// Builds the Axum router with explicit [`ServeOptions`] (such as `--read-only` telemetry mode).
pub fn build_router_with_options(engine: Arc<S2Engine>, opts: ServeOptions) -> axum::Router {
    let state = AppState { engine, opts };
    axum::Router::new()
        .route("/", get(root_handler))
        .route("/ui/styles.css", get(styles_css_handler))
        .route("/ui/kit/kit.css", get(kit_css_handler))
        .route("/ui/kit/settings.js", get(settings_js_handler))
        .route("/ui/app.js", get(app_js_handler))
        .route("/ui/assets/s2-mascot.png", get(mascot_png_handler))
        .route("/api", get(help_handler))
        .route("/api/help", get(help_handler))
        .route("/api/describe", get(describe_overview_handler))
        .route("/api/describe/{domain}", get(describe_domain_handler))
        .route("/api/ask", get(ask_get_handler).post(ask_post_handler))
        .route("/api/this", get(this_handler))
        .route("/api/this/card", get(card_handler))
        .route("/api/this/doctor", get(doctor_handler))
        .route("/api/this/{domain}", get(domain_query_handler))
        .route("/api/this/{domain}/{key}", get(domain_point_lookup_handler))
        .route("/api/lan", get(lan_query_handler))
        .route("/api/lan/cards", get(lan_query_handler))
        .route("/api/lan/{target}/exec", post(lan_exec_handler))
        .route("/api/koi", get(koi_handler))
        .route("/api/explain/{target}", get(explain_handler))
        .route("/api/exec", post(exec_handler))
        .route("/api/query/{domain}", post(wire_query_handler))
        .route("/api/watch/{domain}", get(watch_handler))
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
    let mode = if opts.read_only { "ro" } else { "rw" };

    eprintln!(
        "S² Semantic Substrate Web Adapter v{}\n  listening : http://{bound}\n  adapter   : {} ({:?}, mode={mode})\n  browser   : http://{bound}/   (Accept: text/html)\n  agents    : curl http://{bound}/ | /api/describe | /api/this | /api/this/card | /api/lan/cards | /api/watch/services",
        env!("CARGO_PKG_VERSION"),
        info.adapter_id,
        info.elevation,
    );

    axum::serve(listener, build_router_with_options(engine, opts)).await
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
    available_domains: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    watch_url: Option<String>,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    body: ErrorBody,
}

impl ApiError {
    fn from_s2(err: S2Error) -> Self {
        match err {
            S2Error::Parse { message, hint } => Self {
                status: StatusCode::BAD_REQUEST,
                body: ErrorBody {
                    error: message,
                    kind: "parse",
                    hint,
                    available_domains: None,
                    watch_url: None,
                },
            },
            S2Error::Query {
                domain,
                message,
                hint,
            } => Self {
                status: StatusCode::BAD_REQUEST,
                body: ErrorBody {
                    error: format!("query error on `{domain}`: {message}"),
                    kind: "query",
                    hint,
                    available_domains: None,
                    watch_url: None,
                },
            },
            S2Error::UnknownDomain { requested } => Self {
                status: StatusCode::NOT_FOUND,
                body: ErrorBody {
                    error: format!("unknown domain `{requested}`"),
                    kind: "unknown_domain",
                    hint: "Inspect GET /api/describe for all available domains and aliases.".into(),
                    available_domains: Some(all_canonical_domain_names()),
                    watch_url: None,
                },
            },
            S2Error::NotFound { domain, id } => Self {
                status: StatusCode::NOT_FOUND,
                body: ErrorBody {
                    error: format!("entity `{id}` not found in domain `{domain}`"),
                    kind: "not_found",
                    hint: format!(
                        "List entities via GET /api/this/{domain} or inspect schema via GET /api/describe/{domain}."
                    ),
                    available_domains: None,
                    watch_url: None,
                },
            },
            S2Error::Adapter(msg) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                body: ErrorBody {
                    error: msg,
                    kind: "adapter",
                    hint: "Check host adapter availability or caller elevation via GET /api/this."
                        .into(),
                    available_domains: None,
                    watch_url: None,
                },
            },
        }
    }

    fn bad_request(kind: &'static str, error: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            body: ErrorBody {
                error: error.into(),
                kind,
                hint: hint.into(),
                available_domains: None,
                watch_url: None,
            },
        }
    }

    fn watch_required(spec: &WatchSpec) -> Self {
        let url = build_watch_url(spec);
        Self {
            status: StatusCode::BAD_REQUEST,
            body: ErrorBody {
                error: format!(
                    "watch commands for `{}` require a streaming Server-Sent Events (SSE) endpoint",
                    spec.domain.name()
                ),
                kind: "watch_required",
                hint: format!("Open an SSE stream at GET {url}"),
                available_domains: None,
                watch_url: Some(url),
            },
        }
    }

    fn read_only() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            body: ErrorBody {
                error: "mutations are disabled in read-only telemetry mode (use --dry-run to plan)"
                    .into(),
                kind: "read_only",
                hint: "Append --dry-run to preview the mutation plan without modifying host state, or restart without --read-only."
                    .into(),
                available_domains: None,
                watch_url: None,
            },
        }
    }

    fn from_json_rejection(rej: JsonRejection, hint: impl Into<String>) -> Self {
        Self::bad_request("parse", rej.body_text(), hint)
    }
}

fn command_contains_mutation(cmd: &S2Command) -> bool {
    match cmd {
        S2Command::ServiceAction { dry_run: false, .. } => true,
        S2Command::Batch { clauses, .. } => clauses.iter().any(command_contains_mutation),
        S2Command::FleetExec { inner_cmd, .. } => {
            parse_command_str(inner_cmd).is_ok_and(|inner| command_contains_mutation(&inner))
        }
        _ => false,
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
            "GET /api/this/{domain}",
            "Query domain via ?q=<shell-native-linq> OR individual ?where=&having=&orderby=&skip=&take=&select=",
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
            "POST /api/lan/{target}/exec",
            "Gear-2 fleet fan-out executor accepting {\"cmd\": \"...\"} against a LAN peer or `all` (with capability pruning)",
        ),
        (
            "GET /api/koi",
            "Opportunistic horizontal Koi space summary (space name, verified & uninstrumented peers, local MeshHttps routes)",
        ),
        (
            "GET /api/explain/{target}",
            "Full-stack horizontal (Koi) + vertical (S²) causal explanation for a service, route, or port",
        ),
        (
            "POST /api/exec",
            "Agnostic executor accepting {\"cmd\": \"...\"} (incl. then/also/--dry-run) OR {\"domain\": \"...\", \"wire_query\": {...}}",
        ),
        (
            "POST /api/query/{domain}",
            "Direct linqr-wire WireQuery JSON AST execution against a domain",
        ),
        (
            "GET /api/watch/{domain}",
            "Live Server-Sent Events (text/event-stream) reactive watch stream (?q=&where=&select=&take=&within=&every=&changes_only=&no_initial=); initial matching `snapshot` rows count toward `take` unless `changes_only=true` / `no_initial=true` is passed",
        ),
        (
            "POST /mcp",
            "Streamable HTTP JSON-RPC 2.0 MCP endpoint exposing the 2-tool surface (s2_discover, s2_exec; enforces --read-only)",
        ),
    ])
}

fn build_watch_url(spec: &WatchSpec) -> String {
    let mut parts = Vec::new();
    if let Some(ref key) = spec.point_key {
        parts.push(format!("key={}", percent_encode_query_component(key)));
    }
    if let Some(take) = spec.take {
        parts.push(format!("take={take}"));
    }
    if let Some(within) = spec.within {
        parts.push(format!("within={}ms", within.as_millis()));
    }
    if spec.interval != s2_engine::default_watch_interval() {
        parts.push(format!("every={}ms", spec.interval.as_millis()));
    }
    if spec.no_initial {
        parts.push("no_initial=true".into());
    }
    if parts.is_empty() {
        format!("/api/watch/{}", spec.domain.name())
    } else {
        format!("/api/watch/{}?{}", spec.domain.name(), parts.join("&"))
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
    let manifest = DiscoveryManifest {
        service: "s2-semantic-substrate",
        version: env!("CARGO_PKG_VERSION"),
        target: "this",
        mode: if state.opts.read_only { "ro" } else { "rw" },
        adapter: info.adapter_id,
        os_family: info.os_family,
        caller_user: info.caller_user,
        elevation: format!("{:?}", info.elevation),
        capabilities: info.capabilities,
        linq_grammar: guide.grammar,
        domains: all_canonical_domain_names(),
        endpoints: endpoint_map(),
        examples: vec![
            "GET /api/this",
            "GET /api/this/card",
            "GET /api/this/doctor",
            "GET /api/lan/cards?q=where%20dram_mb%20lt%208192",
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
    Path(domain): Path<String>,
    Query(params): Query<DomainQueryParams>,
) -> Result<impl IntoResponse, ApiError> {
    let canonical = parse_domain_or_404(&domain)?;

    match canonical {
        CanonicalDomain::This => {
            let resp = run_engine_blocking(state.engine, |eng| {
                eng.execute_command(S2Command::HostRollup)
            })
            .await?;
            Ok(Json(resp))
        }
        CanonicalDomain::Card => {
            let resp = run_engine_blocking(state.engine, |eng| {
                eng.execute_command(S2Command::Card)
            })
            .await?;
            Ok(Json(resp))
        }
        CanonicalDomain::Doctor => {
            let resp = run_engine_blocking(state.engine, |eng| {
                eng.execute_command(S2Command::Doctor)
            })
            .await?;
            Ok(Json(resp))
        }
        other => {
            let linq = params.to_linq_string();
            let dq = parse_domain_query_str(other, &linq)?;
            let resp = run_engine_blocking(state.engine, move |eng| {
                eng.execute_command(S2Command::Query(dq))
            })
            .await?;
            Ok(Json(resp))
        }
    }
}

async fn domain_point_lookup_handler(
    State(state): State<AppState>,
    Path((domain, key)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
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

    let resp = run_engine_blocking(state.engine, move |eng| {
        eng.execute_wire_query(canonical, WireQuery::default(), Some(&key))
    })
    .await?;
    Ok(Json(resp))
}

async fn lan_query_handler(
    State(state): State<AppState>,
    Query(params): Query<DomainQueryParams>,
) -> Result<impl IntoResponse, ApiError> {
    let linq = params.to_linq_string();
    let dq = parse_domain_query_str(CanonicalDomain::Lan, &linq)?;
    let resp = run_engine_blocking(state.engine, move |eng| {
        eng.execute_command(S2Command::Query(dq))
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
    Path(target): Path<String>,
    payload: Result<Json<LanExecPayload>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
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
    if state.opts.read_only && command_contains_mutation(&parsed) {
        return Err(ApiError::read_only());
    }

    let resp = run_engine_blocking(state.engine, move |eng| eng.execute_str(&full_cmd)).await?;
    if let S2Response::WatchRequired(spec) = resp {
        return Err(ApiError::watch_required(&spec));
    }
    Ok(Json(resp))
}

async fn koi_handler(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let summary = run_engine_blocking(state.engine, |eng| Ok(eng.koi_space_summary())).await?;
    Ok(Json(summary))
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
    domain: String,
    #[serde(default)]
    point_key: Option<String>,
    #[serde(default)]
    wire_query: WireQuery,
}

async fn exec_handler(
    State(state): State<AppState>,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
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

    if let Some(cmd_val) = obj.get("cmd") {
        let Some(cmd_str) = cmd_val.as_str() else {
            return Err(ApiError::bad_request(
                "parse",
                "`cmd` field must be a string",
                "Example: {\"cmd\": \"services where status=up take 5\"}.",
            ));
        };
        let parsed = parse_command_str(cmd_str)?;
        if state.opts.read_only && command_contains_mutation(&parsed) {
            return Err(ApiError::read_only());
        }
        let resp =
            run_engine_blocking(state.engine, move |eng| eng.execute_command(parsed)).await?;
        if let S2Response::WatchRequired(spec) = resp {
            return Err(ApiError::watch_required(&spec));
        }
        return Ok(Json(resp));
    }

    if obj.contains_key("domain") {
        let wire_req: WireExecPayload = serde_json::from_value(val).map_err(|e| {
            ApiError::bad_request(
                "parse",
                format!("invalid wire query payload: {e}"),
                "Expected {\"domain\": \"services\", \"point_key\": null, \"wire_query\": {...}}.",
            )
        })?;
        let canonical = parse_domain_or_404(&wire_req.domain)?;
        let resp = run_engine_blocking(state.engine, move |eng| {
            eng.execute_wire_query(canonical, wire_req.wire_query, wire_req.point_key.as_deref())
        })
        .await?;
        return Ok(Json(resp));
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
    payload: Result<Json<WireQuery>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let canonical = parse_domain_or_404(&domain)?;
    let Json(wire_query) = payload.map_err(|rej| {
        ApiError::from_json_rejection(
            rej,
            "Send a valid linqr-wire WireQuery JSON object (e.g. {\"take\": 10}).",
        )
    })?;
    let resp = run_engine_blocking(state.engine, move |eng| {
        eng.execute_wire_query(canonical, wire_query, None)
    })
    .await?;
    Ok(Json(resp))
}

#[derive(Debug, Default, Deserialize)]
struct WatchQueryParams {
    q: Option<String>,
    key: Option<String>,
    #[serde(rename = "where")]
    where_clause: Option<String>,
    select: Option<String>,
    take: Option<usize>,
    within: Option<String>,
    every: Option<String>,
    no_initial: Option<bool>,
    changes_only: Option<bool>,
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

async fn watch_handler(
    State(state): State<AppState>,
    Path(domain): Path<String>,
    Query(params): Query<WatchQueryParams>,
) -> Result<impl IntoResponse, ApiError> {
    let canonical = parse_domain_or_404(&domain)?;
    let base_q = params.base_watch_query();
    let mut spec = parse_watch_query_str(canonical, &base_q)?;

    if let Some(ref k) = params.key
        && !k.trim().is_empty()
    {
        spec.point_key = Some(k.trim().to_owned());
    }
    if let Some(take) = params.take {
        spec.take = Some(take);
    }
    if let Some(ref within) = params.within
        && !within.trim().is_empty()
    {
        spec.within = Some(parse_duration(within)?);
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

    Ok(Sse::new(sse_stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive")))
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

async fn mcp_handler(State(state): State<AppState>, body: String) -> Response {
    let engine = state.engine;
    let opts = state.opts;
    let outcome = tokio::task::spawn_blocking(move || {
        handle_mcp_jsonrpc(engine.as_ref(), opts, &body)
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

fn handle_mcp_jsonrpc(engine: &S2Engine, opts: ServeOptions, raw: &str) -> Option<Value> {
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
        "tools/call" => Some(handle_mcp_tools_call(engine, opts, id, params)),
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
                "description": "Execute a Shell-Native LINQ command (e.g. 'this', 'doctor', 'lan cards', 'devices where bus.bottlenecked', 'service Spooler restart --dry-run') or structured wire_query against S².",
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
    opts: ServeOptions,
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
        "s2_exec" => call_mcp_s2_exec(engine, opts, args),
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
    opts: ServeOptions,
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
        if opts.read_only && command_contains_mutation(&parsed) {
            return mcp_tool_error(
                "mutations are disabled in read-only telemetry mode (use --dry-run to plan). Hint: Append --dry-run to preview the mutation plan without modifying host state, or restart without --read-only.",
            );
        }
        return match engine.execute_command(parsed) {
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
    let domain = spec.domain.name();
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
            let _ = axum::serve(listener, app).await;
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

    fn decode_chunked(raw: &str) -> String {
        let mut out = String::new();
        let mut rest = raw;
        while let Some((size_line, after_size)) = rest.split_once("\r\n") {
            let hex_len = size_line.split(';').next().unwrap_or("").trim();
            let Ok(len) = usize::from_str_radix(hex_len, 16) else {
                break;
            };
            if len == 0 {
                break;
            }
            if after_size.len() < len {
                out.push_str(after_size);
                break;
            }
            out.push_str(&after_size[..len]);
            rest = after_size[len..].strip_prefix("\r\n").unwrap_or(&after_size[len..]);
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
        let decoded_body = if is_chunked {
            decode_chunked(&String::from_utf8_lossy(raw_body_bytes))
        } else {
            String::from_utf8_lossy(raw_body_bytes).into_owned()
        };
        let body_bytes = if is_chunked {
            decoded_body.as_bytes().to_vec()
        } else {
            raw_body_bytes.to_vec()
        };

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
        assert_eq!(doc_v["healthy"], false);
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
        let srv = spawn_fleet_server(ServeOptions { read_only: true }).await;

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
        let srv = spawn_fleet_server(ServeOptions { read_only: true }).await;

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
}
