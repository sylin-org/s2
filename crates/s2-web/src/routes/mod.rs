mod fleet;
mod media;
mod meta;
mod query;
mod watch;

pub(super) use fleet::lan_tile_handler;
pub(super) use meta::{
    all_canonical_domain_names, describe_codec_handler, describe_proto_handler, endpoint_map,
    koi_handler, policy_get_handler, policy_put_handler,
};
pub(super) use query::{s2_v1_get_handler, s2_v1_post_handler};
pub(super) use watch::build_watch_url;
#[cfg(test)]
pub(super) use watch::percent_encode_query_component;

use crate::AppState;
use crate::auth::{MaybeConnectInfo, resolve_caller_ring_and_validate};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use s2_engine::mcp::{McpSafetyState, handle_mcp_jsonrpc};
use serde_json::json;

pub(super) async fn mcp_handler(
    State(state): State<AppState>,
    connect_info: MaybeConnectInfo,
    headers: HeaderMap,
    body: String,
) -> Response {
    let caller_ring =
        match resolve_caller_ring_and_validate(&state.engine, connect_info, &headers, true).await {
            Ok(ring) => ring,
            Err(err) => return err.into_response(),
        };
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
        Err(err) => Json(json!({
            "jsonrpc":"2.0", "id":null,
            "error":{"code":-32603, "message":"Internal error", "data":format!("worker task failed: {err}")}
        })).into_response(),
    }
}
