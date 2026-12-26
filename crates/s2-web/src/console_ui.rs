use crate::AppState;
use crate::routes::{all_canonical_domain_names, endpoint_map};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, header};
use axum::response::{Html, IntoResponse, Response};
use serde::Serialize;
use std::collections::BTreeMap;

pub(super) const INDEX_HTML: &str = include_str!("../ui/index.html");
pub(super) const STYLES_CSS: &str = include_str!("../ui/styles.css");
const KIT_CSS: &str = include_str!("../ui/kit/kit.css");
const SETTINGS_JS: &str = include_str!("../ui/kit/settings.js");
pub(super) const APP_JS: &str = include_str!("../ui/app.js");
pub(super) const MASCOT_PNG: &[u8] = include_bytes!("../ui/assets/s2-mascot.png");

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

pub(super) async fn root_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
            "GET /api/v1/s2?c=this",
            "GET /api/v1/s2?c=doctor",
            "GET /api/v1/s2?c=setup",
            "GET /api/v1/s2?c=describe%20system.service.inventory",
            "GET /api/v1/s2?c=ask%20gpu%20vram",
            "GET /api/v1/s2?c=system.service.inventory%20where%20status=up%20take%2010",
            "GET /api/v1/s2?c=service%5BEventLog%5D",
            "GET /api/v1/s2?c=system.package.inventory%20where%20name%20~%20open",
            "GET /api/v1/s2?c=peer.inventory%20where%20dram_mb%20lt%208192",
            "GET /api/v1/s2?c=fleet/all%20suitable%20inference%20vram=12GiB%20ram=16GiB",
            "GET /api/v1/s2?c=watch%20system.service.inventory%20take%205%20within%2010s",
            "GET /api/v1/s2?c=watch%20update",
            "POST /api/v1/s2 {\"cmd\":\"system.device.inventory where bus.bottlenecked\"}",
            "POST /api/v1/s2 {\"cmd\":\"fleet/all system.compute.memory.inventory where medium=vram\"}",
            "POST /api/v1/s2 {\"cmd\":\"fleet/all run update.apply --dry-run\"}",
        ],
        next_step: "Use GET /api/v1/s2?c=<cmd> for cold discovery (help, describe, ask), host triage (this, card, doctor, setup), queries, and live watch streams; use POST /api/v1/s2 for mutations and structured WireQuery execution; manage trust rings via /api/v1/policy.",
    };

    Json(manifest).into_response()
}

pub(super) async fn styles_css_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLES_CSS)
}

pub(super) async fn kit_css_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], KIT_CSS)
}

pub(super) async fn settings_js_handler() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        SETTINGS_JS,
    )
}

pub(super) async fn app_js_handler() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        APP_JS,
    )
}

pub(super) async fn mascot_png_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png")], MASCOT_PNG)
}
