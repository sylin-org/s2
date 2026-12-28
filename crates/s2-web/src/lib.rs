#![forbid(unsafe_code)]

mod member;

mod auth;
mod console_ui;
mod routes;
mod sse;

use auth::{Ingress, classify_caller_ring, has_forwarding_headers};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use console_ui::{
    app_js_handler, kit_css_handler, mascot_png_handler, root_handler, settings_js_handler,
    styles_css_handler,
};
use routes::{
    all_canonical_domain_names, build_watch_url, describe_codec_handler, describe_proto_handler,
    koi_handler, lan_tile_handler, mcp_handler, policy_get_handler, policy_put_handler,
    s2_get_handler, s2_post_handler,
};
use s2_engine::{S2Engine, S2Error, WatchSpec};
use s2_spec::{PolicyDenial, TrustRing};
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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
        .route("/api/v1/s2", get(s2_get_handler).post(s2_post_handler))
        .route(
            "/api/v1/policy",
            get(policy_get_handler).put(policy_put_handler),
        )
        .route("/api/v1/tile/{target}", get(lan_tile_handler))
        .route("/api/v1/koi", get(koi_handler))
        .route("/api/v1/codec", get(describe_codec_handler))
        .route("/api/v1/proto/{resource}", get(describe_proto_handler))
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
    serve_listeners(engine, listener, None, opts).await
}

/// Ordinary Koi HTTPS forwards opaque bytes over loopback without a caller
/// verdict. Never put that traffic on the direct operator listener.
pub async fn serve_listeners(
    engine: Arc<S2Engine>,
    listener: tokio::net::TcpListener,
    proxy: Option<tokio::net::TcpListener>,
    opts: ServeOptions,
) -> Result<(), std::io::Error> {
    serve_with_member(engine, listener, proxy, opts, None).await
}

/// The identity lookup checks the current local roster entry. Privileged
/// ingress is isolated from TCP and shares the same runtime policy and lock.
pub type MemberLookup = Arc<dyn Fn() -> Option<(String, String)> + Send + Sync>;

/// Set S2_POLICY_HOT_RELOAD=1 to follow edits to the default policy file.
pub async fn serve_with_member(
    engine: Arc<S2Engine>,
    listener: tokio::net::TcpListener,
    proxy: Option<tokio::net::TcpListener>,
    opts: ServeOptions,
    lookup: Option<MemberLookup>,
) -> Result<(), std::io::Error> {
    serve_observed(engine, listener, proxy, opts, lookup, None).await
}

/// The observer can receive only a numeric status. Request data never enters the log.
pub type StatusObserver = Arc<dyn Fn(u16) + Send + Sync>;

pub async fn serve_observed(
    engine: Arc<S2Engine>,
    listener: tokio::net::TcpListener,
    proxy: Option<tokio::net::TcpListener>,
    opts: ServeOptions,
    lookup: Option<MemberLookup>,
    observer: Option<StatusObserver>,
) -> Result<(), std::io::Error> {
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
        "S² Semantic Substrate Web Adapter v{}\n  listening : http://{bound}\n  adapter   : {} ({:?}, mode={mode}, posture={posture})\n  browser   : http://{bound}/   (Accept: text/html)\n  agents    : curl http://{bound}/ | /api/v1/s2?c=card | /api/v1/s2?c=describe | /api/v1/s2?c=watch%20system.service.inventory",
        env!("CARGO_PKG_VERSION"),
        info.adapter_id,
        info.elevation,
    );

    let reload = auth::follow_policy(engine.clone());
    let app = build_router_with_options(engine, opts);
    let app = if let Some(observe) = observer {
        app.layer(axum::middleware::map_response(move |response: Response| {
            let observe = observe.clone();
            async move {
                let code = response.status().as_u16();
                let _ = tokio::task::spawn_blocking(move || observe(code)).await;
                response
            }
        }))
    } else {
        app
    };
    let mut local = app.clone();
    if proxy.is_some() && lookup.is_some() {
        local = local.route("/api/v1/member/{name}/{resource}", get(member::relay));
        #[cfg(windows)]
        {
            local = local.route(
                "/api/v1/member/{name}/metrics/{pin}",
                axum::routing::post(member::metrics).layer(axum::Extension(bound.port())),
            );
        }
    }
    let direct = axum::serve(
        listener,
        local.into_make_service_with_connect_info::<SocketAddr>(),
    );
    if let Some(proxy) = proxy {
        let member = member::run(app.clone(), lookup);
        let unverified = app.layer(axum::Extension(Ingress(TrustRing::Lan)));
        tokio::select! {
            () = reload => unreachable!("policy watcher is scoped to the server"),
            () = member => unreachable!("member worker never returns"),
            result = direct => result,
            result = axum::serve(proxy, unverified) => result,
        }
    } else {
        tokio::select! {
            () = reload => unreachable!("policy watcher is scoped to the server"),
            result = direct => result,
        }
    }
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
            S2Error::Parse { message, hint } => Self::new(
                StatusCode::BAD_REQUEST,
                ErrorBody::simple("parse", message, hint),
            ),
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
                    "Inspect GET /api/v1/s2?c=describe for all available resources and monikers.",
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
                        "List entities via GET /api/v1/s2?c={domain} or inspect schema via GET /api/v1/s2?c=describe%20{domain}."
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
                        "List active capabilities via GET /api/v1/s2?c=capability.inventory.".into()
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
                    "Check host adapter availability or caller elevation via GET /api/v1/s2?c=this.",
                ),
            ),
        }
    }

    fn policy_denied(denial: PolicyDenial) -> Self {
        Self::from_s2(S2Error::PolicyDenied(Box::new(denial)))
    }

    fn bad_request(kind: &'static str, error: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            ErrorBody::simple(kind, error, hint),
        )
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
                "Unlock the safety lock from localhost (top-bar Lock chip or PUT /api/v1/policy {\"locked\":false}), or append --dry-run to preview.",
            ),
        )
    }

    fn from_json_rejection(rej: JsonRejection, hint: impl Into<String>) -> Self {
        Self::bad_request("parse", rej.body_text(), hint)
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
// Integration Tests (Real HTTP/1.1 over 127.0.0.1:0 with FixtureAdapter)
// ============================================================================

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "../../isolated_test.rs"]
mod isolated_test;

#[cfg(test)]
#[path = "../../test_support.rs"]
mod test_support;
