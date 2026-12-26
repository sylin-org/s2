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
use crate::auth::{
    MaybeConnectInfo, check_command_policy, command_contains_mutation,
    resolve_caller_ring_and_validate,
};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use linqr_wire::WireQuery;
use query::execute_command_for_caller;
use s2_engine::{S2Engine, S2Error, S2Response, WatchSpec, parse_command_str};
use s2_spec::{CanonicalDomain, PolicyVerb, TrustRing};
use serde_json::{Value, json};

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
    let engine = &engine.for_caller(caller_ring, safety.effective_read_only);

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
        "tools/list" => Some(mcp_jsonrpc_result(
            id,
            mcp_tools_list_payload(engine, safety.effective_read_only),
        )),
        "tools/call" => Some(handle_mcp_tools_call(engine, safety, caller_ring, id, params)),
        _ => Some(mcp_jsonrpc_error(
            id,
            MCP_ERR_METHOD_NOT_FOUND,
            "Method not found",
            Some(json!({ "method": method })),
        )),
    }
}

fn mcp_tools_list_payload(engine: &S2Engine, read_only: bool) -> Value {
    json!({
        "tools": [
            {
                "name": "s2_discover",
                "description": "Cold zero-I/O discovery for S² host substrate: help guide, domain schemas/enums, or natural-language intent lookup.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true
                },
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
                "_meta": {"s2/domains": engine.wire_domains()},
                "description": "Execute a Shell-Native LINQ command (e.g. 'this', 'doctor', 'lan cards', 'lan/all suitable inference vram=12GiB ram=16GiB', 'service Spooler restart --dry-run') or structured wire_query against S².",
                "annotations": {
                    "readOnlyHint": read_only,
                    "destructiveHint": !read_only
                },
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
        "s2_discover" => call_mcp_s2_discover(engine, args, caller_ring, safety.effective_read_only),
        "s2_exec" => call_mcp_s2_exec(engine, safety, caller_ring, args),
        _ => mcp_tool_error(&format!(
            "unknown tool `{name}`; available tools: s2_discover, s2_exec"
        )),
    };

    mcp_jsonrpc_result(id, result)
}

fn call_mcp_s2_discover(engine: &S2Engine, args: &serde_json::Map<String, Value>, caller_ring: TrustRing, read_only: bool) -> Value {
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

            if let Some(raw) = domain_arg
                && CanonicalDomain::parse(raw).is_none()
                && let Ok(path) = s2_spec::NamespacePath::parse(raw)
                && s2_spec::manifest::resolve(&path).is_some()
            {
                return match engine.describe_namespace_for_caller(&path, caller_ring, read_only) {
                    Ok(d) => mcp_tool_response(&S2Response::DescribeNamespace(d)),
                    Err(e) => mcp_tool_s2_error(&e),
                };
            }
            match domain_arg {
                Some(raw_domain) => match CanonicalDomain::parse(raw_domain) {
                    Some(cd) => match engine.discover_domain(cd) {
                        Ok(value) => mcp_tool_ok(value.to_string()),
                        Err(err) => mcp_tool_error(&err.to_string()),
                    },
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
                "mutations are paused by the runtime safety lock (use --dry-run to preview). Hint: Unlock the safety lock from localhost (top-bar Lock chip or PUT /api/v1/policy {\"locked\":false}), or append --dry-run to preview.",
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

    let point_key = args
        .get("point_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let wire_query = match args.get("wire_query") {
        None | Some(Value::Null) => WireQuery::default(),
        Some(val) => match WireQuery::try_from(val.clone()) {
            Ok(wq) => wq,
            Err(err) => {
                return mcp_tool_error(&format!(
                    "invalid `wire_query` JSON AST: {err}. Hint: inspect fields via s2_discover(mode=\"describe\", domain=\"{}\") or pass a Shell-Native LINQ string via `cmd`.",
                    raw_domain
                ));
            }
        },
    };

    if CanonicalDomain::parse(raw_domain).is_none()
        && let Ok(path) = s2_spec::NamespacePath::parse(raw_domain)
        && s2_spec::manifest::resolve(&path).is_some()
    {
        return match engine.execute_resource_query(raw_domain, wire_query, point_key, false, caller_ring, safety.effective_read_only) {
            Ok(resp) => finish_mcp_exec_response(resp),
            Err(err) => mcp_tool_s2_error(&err),
        };
    }
    let Some(domain) = CanonicalDomain::parse(raw_domain) else {
        return mcp_tool_s2_error(&S2Error::UnknownDomain {
            requested: raw_domain.to_owned(),
        });
    };

    if domain != CanonicalDomain::Capabilities {
        let policy_target = format!("system.telemetry.{}", domain.name());
        if let Err(err) = engine.check_policy(
            &policy_target,
            PolicyVerb::Read,
            caller_ring,
            safety.effective_read_only,
        ) {
            return mcp_tool_s2_error(&err);
        }
    }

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
         Use CLI `s2 watch {target} ...` for NDJSON streaming, `GET /api/v1/s2?c=watch%20{domain}` (SSE via `s2 serve`), \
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
