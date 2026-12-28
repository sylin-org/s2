//! Synchronous MCP dispatch shared by newline-delimited stdio and HTTP.
#[cfg(feature = "fleet")]
use crate::parse_fleet_scope_prefix;
#[cfg(feature = "media")]
use crate::pipeline::PipelineSpec;
use crate::{S2Command, S2Engine, S2Error, S2Response, WatchSpec, parse_command_str};
use s2_spec::{PolicyDenial, PolicyVerb, ResourcePath, TrustRing};
use serde_json::{Value, json};

const MCP_DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const MCP_SERVER_NAME: &str = "s2-semantic-substrate";
const MCP_SERVER_INSTRUCTIONS: &str = "Use s2_discover(mode='help'|'describe'|'ask') for cold zero-I/O schema/intent lookup, then s2_exec(cmd=...) for Shell-Native LINQ queries, host doctor audits, or --dry-run plans.";

const MCP_ERR_PARSE: i64 = -32700;
const MCP_ERR_INVALID_REQUEST: i64 = -32600;
const MCP_ERR_METHOD_NOT_FOUND: i64 = -32601;
const MCP_ERR_INVALID_PARAMS: i64 = -32602;

#[derive(Clone, Copy, Debug)]
pub struct McpSafetyState {
    pub read_only_clamp: bool,
    pub effective_read_only: bool,
}

/// Returns no response for notifications. The transport authenticates the caller.
pub fn handle_mcp_jsonrpc(
    engine: &S2Engine,
    safety: McpSafetyState,
    caller_ring: TrustRing,
    raw: &str,
) -> Option<Value> {
    let engine = &engine.for_caller(caller_ring, safety.effective_read_only);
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
                    "system.capability.inventory": {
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
        "tools/call" => Some(handle_mcp_tools_call(
            engine,
            safety,
            caller_ring,
            id,
            params,
        )),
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
                "description": "Find resources, schemas and commands.",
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
                        "resource": {
                            "type": "string",
                            "description": "Resource to describe, e.g. playback.inventory"
                        },
                        "intent": {
                            "type": "string",
                            "description": "Goal for mode=ask"
                        }
                    },
                    "additionalProperties":false,"required": ["mode"]
                }
            },
            {
                "name": "s2_exec",
                "_meta": {"s2/resources":engine.wire_resources()},
                "description": "Run a command or a structured query.",
                "annotations": {
                    "readOnlyHint": read_only,
                    "destructiveHint": !read_only
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties":false,
                    "oneOf":[{"required":["cmd"],"maxProperties":1},{"required":["resource"]}],
                    "properties": {
                        "version":{"type":"integer","const":s2_spec::RESOURCE_QUERY_PROTOCOL_VERSION},
                        "details":{"type":"boolean"},
                        "cmd": {
                            "type": "string",
                            "description": "Command"
                        },
                        "resource": {
                            "type": "string",
                            "description": "Catalog path or moniker"
                        },
                        "point_key": {
                            "type": "string",
                            "description": "Inventory key"
                        },
                        "wire_query": {
                            "type": "object",
                            "description": "See s2_discover describe for permitted wire_tool fields"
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
        "s2_discover" => {
            call_mcp_s2_discover(engine, args, caller_ring, safety.effective_read_only)
        }
        "s2_exec" => call_mcp_s2_exec(engine, safety, caller_ring, args),
        _ => mcp_tool_error(&format!(
            "unknown tool `{name}`; available tools: s2_discover, s2_exec"
        )),
    };

    mcp_jsonrpc_result(id, result)
}

fn call_mcp_s2_discover(
    engine: &S2Engine,
    args: &serde_json::Map<String, Value>,
    caller_ring: TrustRing,
    read_only: bool,
) -> Value {
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "mode" | "resource" | "intent"))
    {
        return mcp_tool_error("Expected mode, resource or intent.");
    }
    let Some(mode) = args.get("mode").and_then(Value::as_str) else {
        return mcp_tool_error(
            "missing required `mode` argument; expected one of: \"help\", \"describe\", \"ask\"",
        );
    };

    match mode.trim().to_ascii_lowercase().as_str() {
        "help" => mcp_tool_response(&S2Response::Help(engine.help())),
        "describe" => {
            let Some(value) = args.get("resource") else {
                return mcp_tool_response(&S2Response::DescribeOverview(
                    engine.describe_overview(),
                ));
            };
            let Some(raw) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return mcp_tool_error("Expected a resource path.");
            };
            if let Some(id) = ResourcePath::resolve(raw).filter(|id| id.node().schema.is_some()) {
                return match engine.discover_domain(id) {
                    Ok(value) => mcp_tool_ok(value.to_string()),
                    Err(err) => mcp_tool_error(&err.to_string()),
                };
            }
            let Ok(path) = s2_spec::NamespacePath::parse(raw) else {
                return mcp_tool_s2_error(&S2Error::UnknownDomain {
                    requested: raw.to_owned(),
                });
            };
            match engine.describe_namespace_for_caller(&path, caller_ring, read_only) {
                Ok(d) => mcp_tool_response(&S2Response::DescribeNamespace(d)),
                Err(e) => mcp_tool_s2_error(&e),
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

pub fn command_contains_mutation(cmd: &S2Command) -> bool {
    match cmd {
        S2Command::NamespaceSet { dry_run: false, .. }
        | S2Command::NamespaceRun { dry_run: false, .. } => true,
        S2Command::Batch { clauses, .. } => clauses.iter().any(command_contains_mutation),
        #[cfg(feature = "fleet")]
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            parse_command_str(stripped).is_ok_and(|inner| command_contains_mutation(&inner))
        }
        _ => false,
    }
}

pub fn watch_policy_target(spec: &WatchSpec) -> String {
    if let Some(ref sp) = spec.spectrum {
        sp.policy_namespace()
    } else if let Some(ref disp) = spec.display {
        disp.policy_namespace()
    } else if let Some(ref con) = spec.console {
        con.policy_namespace()
    } else if let Some(ref ns) = spec.namespace {
        ns.policy_namespace().to_owned()
    } else {
        spec.domain.name().to_owned()
    }
}

#[cfg(feature = "media")]
pub fn check_pipeline_policy(
    engine: &S2Engine,
    pipeline: &PipelineSpec,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<(), S2Error> {
    let scoped = engine.for_caller(caller_ring, read_only);
    for target in pipeline.to_graph()?.policy_targets() {
        scoped.authorize_media_target(&target)?;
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

pub fn check_command_policy(
    engine: &S2Engine,
    cmd: &S2Command,
    caller_ring: TrustRing,
    read_only: bool,
) -> Result<(), S2Error> {
    let read = |domain: &str| engine.check_policy(domain, PolicyVerb::Read, caller_ring, read_only);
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
        #[cfg(feature = "fleet")]
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            if let Ok(inner) = parse_command_str(stripped) {
                check_command_policy(engine, &inner, caller_ring, read_only)
            } else {
                Ok(())
            }
        }
        #[cfg(not(feature = "fleet"))]
        S2Command::FleetExec { .. } => Err(S2Error::Adapter(
            "Fleet execution requires the fleet feature".into(),
        )),
        S2Command::Watch(spec) => {
            #[cfg(feature = "media")]
            if let Some(ref pipeline) = spec.pipeline {
                return check_pipeline_policy(engine, pipeline, caller_ring, read_only);
            }
            let target = watch_policy_target(spec);
            engine.check_policy(&target, PolicyVerb::Stream, caller_ring, read_only)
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
        S2Command::HostRollup => read("system.host"),
        S2Command::Card => read("system.host.card"),
        S2Command::Doctor => read("system.host.audit"),
        S2Command::Setup { .. } => read("system.host.setup"),
        S2Command::Explain(_) => read("system.host.explain"),
        S2Command::Snapshot { .. } => read("system.host.snapshot"),
        S2Command::Diff { .. } => read("system.host.diff"),
        S2Command::WorkloadRecommend { .. } => read("system.host.suitable"),
        S2Command::Query(q) => read(q.domain.name()),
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
        if args.len() != 1 {
            return mcp_tool_error("Pass cmd alone or supply a resource query.");
        }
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
                    "mutations are disabled in read-only MCP mode (--read-only). Append --dry-run to preview the mutation plan without modifying host state.",
                );
            }
            return mcp_tool_error(
                "mutations are paused by the runtime safety lock (use --dry-run to preview). Hint: Unlock the safety lock from localhost (top-bar Lock chip or PUT /api/v1/policy {\"locked\":false}), or append --dry-run to preview.",
            );
        }
        return match engine.execute_command(parsed) {
            Ok(resp) => finish_mcp_exec_response(resp),
            Err(err) => mcp_tool_s2_error(&err),
        };
    }

    let Some(raw) = args.get("resource").and_then(Value::as_str) else {
        return mcp_tool_error("s2_exec requires either `cmd` or `resource`.");
    };
    let Some(resource) = ResourcePath::resolve(raw) else {
        return mcp_tool_s2_error(&S2Error::UnknownDomain {
            requested: raw.to_owned(),
        });
    };
    let mut request = Value::Object(args.clone());
    request["resource"] = json!(resource.name());
    let request: s2_spec::ResourceWireQuery = match serde_json::from_value(request) {
        Ok(req) => req,
        Err(err) => {
            return mcp_tool_error(&format!(
                "invalid `wire_query` request: {err}. Inspect fields via s2_discover."
            ));
        }
    };
    match engine.execute_wire_query_with_details(
        request.resource,
        request.wire_query,
        request.point_key.as_deref(),
        request.details || request.point_key.is_some(),
    ) {
        Ok(resp) => finish_mcp_exec_response(resp),
        Err(e) => mcp_tool_s2_error(&e),
    }
}

fn finish_mcp_exec_response(resp: S2Response) -> Value {
    if let Some(spec) = find_mcp_watch_spec(&resp) {
        return mcp_tool_error(&mcp_watch_guidance_message(spec));
    }
    let mut result = mcp_tool_response(&resp);
    result["isError"] = Value::Bool(resp.action_failed());
    result
}

fn find_mcp_watch_spec(resp: &S2Response) -> Option<&WatchSpec> {
    match resp {
        S2Response::WatchRequired(spec) => Some(spec),
        S2Response::Batch { results, .. } => results.iter().find_map(find_mcp_watch_spec),
        _ => None,
    }
}

fn mcp_watch_guidance_message(spec: &WatchSpec) -> String {
    #[cfg(feature = "media")]
    let is_pipeline = spec.pipeline.is_some();
    #[cfg(not(feature = "media"))]
    let is_pipeline = false;
    let domain = if is_pipeline {
        "pipeline"
    } else if let Some(ref ns) = spec.namespace {
        ns.canonical.as_str()
    } else if let Some(ref spectrum) = spec.spectrum {
        match spectrum.direction {
            s2_spec::AudioDirection::Playback => "playback.spectrum",
            s2_spec::AudioDirection::Recording => "recording.spectrum",
        }
    } else if spec.display.is_some() {
        "display.capture"
    } else {
        spec.domain.name()
    };
    let target = match &spec.point_key {
        Some(k) => format!(
            "{}[{k}]",
            domain.strip_suffix(".inventory").unwrap_or(domain)
        ),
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
            "hint": "Call s2_discover(mode=\"describe\") to list resources and monikers.",
        }),
        S2Error::NotFound { domain, id } => json!({
            "error": format!("entity `{id}` not found in domain `{domain}`"),
            "kind": "not_found",
            "domain": domain,
            "id": id,
            "hint": format!("List entities with s2_exec(cmd=\"{domain}\") or inspect schema via s2_discover(mode=\"describe\", resource=\"{domain}\")."),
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
                "Inspect active capabilities via s2_exec(cmd=\"capability.inventory\").".to_owned()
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
    json!({"content":[{"type":"text","text":text}],"isError":false})
}

fn mcp_tool_error(message: &str) -> Value {
    json!({"content":[{"type":"text","text":message}],"isError":true})
}

fn mcp_jsonrpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "result":result})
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FixtureAdapter;
    use std::sync::Arc;

    fn handle_jsonrpc_message(engine: &S2Engine, raw: &str) -> Option<Value> {
        handle_jsonrpc_message_with_options(engine, raw, false)
    }

    fn handle_jsonrpc_message_with_options(
        engine: &S2Engine,
        raw: &str,
        read_only: bool,
    ) -> Option<Value> {
        let safety = McpSafetyState {
            read_only_clamp: read_only,
            effective_read_only: read_only,
        };
        handle_mcp_jsonrpc(engine, safety, TrustRing::Local, raw)
    }

    fn fixture_engine() -> S2Engine {
        S2Engine::isolated(Arc::new(FixtureAdapter))
    }

    #[test]
    fn discovery_includes_declared_operations_for_both_descriptor_shapes() {
        let engine = fixture_engine();
        for node in s2_spec::Catalog::nodes().filter(|n| !n.ops.is_empty()) {
            let result = extract_tool_json(&call_tool(
                &engine,
                1,
                "s2_discover",
                json!({"mode":"describe","resource":node.path}),
            ));
            assert_eq!(
                result["ops"],
                json!(
                    node.ops
                        .iter()
                        .map(|op| op.descriptor())
                        .collect::<Vec<_>>()
                ),
                "{}",
                node.path
            );
        }
    }
    #[test]
    fn reject_legacy_and_ambiguous_arguments() {
        let engine = fixture_engine();
        for (name, args) in [
            (
                "s2_discover",
                json!({"mode":"describe","domain":"system.process.inventory"}),
            ),
            (
                "s2_exec",
                json!({"domain":"system.process.inventory","wire_query":{}}),
            ),
            (
                "s2_exec",
                json!({"resource":"system.process.inventory","cmd":"card"}),
            ),
            (
                "s2_exec",
                json!({"resource":"system.process.inventory","version":1}),
            ),
        ] {
            assert_eq!(call_tool(&engine, 1, name, args)["result"]["isError"], true);
        }
    }

    fn call_tool(engine: &S2Engine, id: i64, name: &str, arguments: Value) -> Value {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments
            }
        });
        handle_jsonrpc_message(engine, &req.to_string()).expect("expected response")
    }

    fn extract_tool_json(resp: &Value) -> Value {
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(
            resp["result"]["isError"], false,
            "unexpected tool error: {resp}"
        );
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("expected text content");
        serde_json::from_str(text).expect("expected valid JSON payload in tool content")
    }

    #[test]
    fn initialize_handshake_notification_and_ping() {
        let engine = fixture_engine();

        // initialize echoes requested protocolVersion
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "system.capability.inventory": {},
                "clientInfo": { "name": "test-client", "version": "0.1.0" }
            }
        });
        let init_resp = handle_jsonrpc_message(&engine, &init_req.to_string()).unwrap();
        assert_eq!(init_resp["jsonrpc"], "2.0");
        assert_eq!(init_resp["id"], 1);
        assert_eq!(init_resp["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(
            init_resp["result"]["system.capability.inventory"],
            json!({ "tools": {} })
        );
        assert_eq!(
            init_resp["result"]["serverInfo"]["name"],
            "s2-semantic-substrate"
        );
        assert_eq!(
            init_resp["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(
            init_resp["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("s2_discover")
        );

        // initialize without protocolVersion falls back to 2024-11-05
        let init_default = handle_jsonrpc_message(
            &engine,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}"#,
        )
        .unwrap();
        assert_eq!(init_default["result"]["protocolVersion"], "2024-11-05");

        // notifications/initialized returns None (no response)
        let notif = handle_jsonrpc_message(
            &engine,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        );
        assert!(notif.is_none());

        // ping returns empty object {}
        let ping =
            handle_jsonrpc_message(&engine, r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#)
                .unwrap();
        assert_eq!(ping["jsonrpc"], "2.0");
        assert_eq!(ping["id"], "p1");
        assert_eq!(ping["result"], json!({}));
    }

    #[test]
    fn mcp_tools_list_reflects_permit_and_read_only() {
        let engine = fixture_engine();
        let response = handle_jsonrpc_message_with_options(
            &engine,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            true,
        )
        .unwrap();
        let exec = &response["result"]["tools"][1];
        assert_eq!(exec["annotations"]["readOnlyHint"], true);
        assert!(
            exec["_meta"]["s2/resources"]
                .as_array()
                .unwrap()
                .contains(&json!("system.service.inventory"))
        );
        let schema = extract_tool_json(&call_tool(
            &engine,
            2,
            "s2_discover",
            json!({"mode":"describe", "resource":"system.service.inventory"}),
        ));
        assert!(
            schema["wire_tool"]["inputSchema"]["x-linqr-entity"]["properties"]["id"].is_object()
        );
    }

    #[test]
    fn tools_list_exposes_strictly_two_compact_tools() {
        let engine = fixture_engine();
        let resp = handle_jsonrpc_message(
            &engine,
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/list"}"#,
        )
        .unwrap();

        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], 10);
        let tools = resp["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "s2_discover");
        assert_eq!(tools[1]["name"], "s2_exec");

        let serialized = serde_json::to_string(&resp["result"]).unwrap();
        assert!(
            serialized.len()
                < 1400
                    + serde_json::to_string(&engine.wire_resources())
                        .unwrap()
                        .len(),
            "tools/list schema too large ({} bytes): {serialized}",
            serialized.len()
        );
        assert_eq!(tools[0]["annotations"]["readOnlyHint"], true);
        assert_eq!(tools[0]["annotations"]["destructiveHint"], false);
        assert_eq!(tools[1]["annotations"]["readOnlyHint"], false);
        assert_eq!(tools[1]["annotations"]["destructiveHint"], true);

        // Read-only mode flips s2_exec annotations and blocks live mutations while allowing --dry-run
        let ro_opts = true;
        let ro_list = handle_jsonrpc_message_with_options(
            &engine,
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/list"}"#,
            ro_opts,
        )
        .unwrap();
        assert_eq!(
            ro_list["result"]["tools"][1]["annotations"]["readOnlyHint"],
            true
        );
        assert_eq!(
            ro_list["result"]["tools"][1]["annotations"]["destructiveHint"],
            false
        );

        let ro_mutate = handle_jsonrpc_message_with_options(
            &engine,
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"run service/Spooler.restart"}}}"#,
            ro_opts,
        )
        .unwrap();
        assert_eq!(ro_mutate["result"]["isError"], true);
        assert!(
            ro_mutate["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("read-only MCP mode")
        );

        let ro_dry = handle_jsonrpc_message_with_options(
            &engine,
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"run service/Spooler.restart --dry-run"}}}"#,
            ro_opts,
        )
        .unwrap();
        assert_eq!(ro_dry["result"]["isError"], false);
    }

    #[test]
    fn tools_call_s2_discover_help_describe_and_ask() {
        let engine = fixture_engine();

        // help
        let help_resp = call_tool(&engine, 1, "s2_discover", json!({ "mode": "help" }));
        let help = extract_tool_json(&help_resp);
        assert_eq!(help["kind"], "help");
        assert_eq!(help["name"], "s2");
        assert!(help["domains"].as_array().unwrap().len() >= 9);

        // describe overview
        let ov_resp = call_tool(&engine, 2, "s2_discover", json!({ "mode": "describe" }));
        let ov = extract_tool_json(&ov_resp);
        assert_eq!(ov["kind"], "describe_overview");
        assert_eq!(ov["adapter"], "fixture/windows-sim");
        assert!(ov["domains"].as_array().unwrap().len() >= 9);

        // describe domain (services)
        let svc_resp = call_tool(
            &engine,
            3,
            "s2_discover",
            json!({ "mode": "describe", "resource": "system.service.inventory" }),
        );
        let svc = extract_tool_json(&svc_resp);
        assert_eq!(svc["kind"], "describe_domain");
        assert_eq!(svc["domain"], "system.service.inventory");
        assert_eq!(svc["verbs"].as_array().unwrap().len(), 5);

        // ask ("gpu vram")
        let ask_resp = call_tool(
            &engine,
            4,
            "s2_discover",
            json!({ "mode": "ask", "intent": "gpu vram" }),
        );
        let ask = extract_tool_json(&ask_resp);
        assert_eq!(ask["kind"], "ask");
        assert_eq!(ask["cold_inert"], true);
        let matches = ask["matches"].as_array().unwrap();
        assert!(!matches.is_empty());
        assert_eq!(
            matches[0]["cli"],
            "s2 system.compute.memory.inventory where medium=vram"
        );
    }

    #[test]
    fn namespace_discovery_uses_the_registered_inventory_provider() {
        let engine = fixture_engine();
        for domain in ["system.package.inventory", "system.process.inventory"] {
            let reply = call_tool(
                &engine,
                1,
                "s2_discover",
                json!({"mode":"describe","resource":domain}),
            );
            let desc = extract_tool_json(&reply);
            assert_eq!(desc["domain"], domain);
            assert!(
                desc["wire_tool"]["inputSchema"]["x-linqr-entity"]["properties"].is_object(),
                "{domain}"
            );
        }
    }

    #[test]
    fn tools_call_s2_exec_cmd_and_structured_wire_query() {
        let engine = fixture_engine();

        // Shell-Native LINQ: doctor
        let doc_resp = call_tool(&engine, 1, "s2_exec", json!({ "cmd": "doctor" }));
        let doc = extract_tool_json(&doc_resp);
        assert_eq!(doc["kind"], "doctor");
        assert_eq!(doc["health"], "attention");
        assert_eq!(doc["coverage"]["state"], "available");
        assert!(doc["anomaly_count"].as_u64().unwrap() >= 4);

        // Shell-Native LINQ: system.service.inventory where status=up (and backwards-compatible `this system.service.inventory ...`)
        for cmd in [
            "system.service.inventory where status=up",
            "this system.service.inventory where status=up",
        ] {
            let svc_resp = call_tool(&engine, 2, "s2_exec", json!({ "cmd": cmd }));
            let svc = extract_tool_json(&svc_resp);
            assert_eq!(svc["kind"], "query_result");
            assert_eq!(svc["domain"], "system.service.inventory");
            assert_eq!(svc["count"], 3);
        }

        // Shell-Native LINQ: dry-run run service/with.stop blast radius
        let mut_resp = call_tool(
            &engine,
            3,
            "s2_exec",
            json!({ "cmd": "run service/RpcSs.stop --dry-run" }),
        );
        let receipt = extract_tool_json(&mut_resp);
        assert_eq!(receipt["kind"], "mutation");
        assert_eq!(receipt["entity_id"], "RpcSs");
        assert_eq!(receipt["verb"], "stop");
        assert_eq!(receipt["dry_run"], true);
        assert_eq!(receipt["outcome"], "planned_dry_run");
        assert_eq!(receipt["blast_radius_count"], 1);

        // Structured domain + WireQuery JSON AST
        let wq_resp = call_tool(
            &engine,
            4,
            "s2_exec",
            json!({
                "resource": "system.service.inventory",
                "wire_query": {
                    "filter": { "field": "status", "op": "eq", "value": "up" },
                    "order_by": [{ "field": "id", "dir": "desc" }],
                    "select": ["id", "status"]
                }
            }),
        );
        let wq = extract_tool_json(&wq_resp);
        assert_eq!(wq["kind"], "query_result");
        assert_eq!(wq["domain"], "system.service.inventory");
        assert_eq!(wq["count"], 3);
        assert_eq!(wq["rows"][0]["id"], "RpcSs");
        assert_eq!(wq["rows"][1]["id"], "EventLog");
        assert_eq!(wq["rows"][2]["id"], "Dhcp");

        // Structured domain + O(1) point_key lookup without wire_query
        let pk_resp = call_tool(
            &engine,
            5,
            "s2_exec",
            json!({
                "resource": "system.service.inventory",
                "point_key": "EventLog"
            }),
        );
        let pk = extract_tool_json(&pk_resp);
        assert_eq!(pk["kind"], "namespace_read");
        assert_eq!(pk["value"]["entries"]["id"], "EventLog");

        // Watch command returns clean request/response guidance as tool error
        let watch_resp = call_tool(
            &engine,
            6,
            "s2_exec",
            json!({ "cmd": "watch system.service.inventory where status=up" }),
        );
        assert_eq!(watch_resp["result"]["isError"], true);
        let watch_msg = watch_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(watch_msg.contains("s2 watch system.service.inventory"));
        assert!(watch_msg.contains("/api/v1/s2?c=watch%20system.service.inventory"));
    }

    #[test]
    fn jsonrpc_and_tool_error_cases() {
        let engine = fixture_engine();

        // Malformed JSON -> -32700
        let parse_err = handle_jsonrpc_message(&engine, "{not-valid-json").unwrap();
        assert_eq!(parse_err["jsonrpc"], "2.0");
        assert_eq!(parse_err["id"], Value::Null);
        assert_eq!(parse_err["error"]["code"], MCP_ERR_PARSE);

        // Unknown method -> -32601
        let unknown_method = handle_jsonrpc_message(
            &engine,
            r#"{"jsonrpc":"2.0","id":77,"method":"resources/list"}"#,
        )
        .unwrap();
        assert_eq!(unknown_method["id"], 77);
        assert_eq!(unknown_method["error"]["code"], MCP_ERR_METHOD_NOT_FOUND);

        // Unknown tool -> isError: true
        let unknown_tool = call_tool(&engine, 78, "s2_bogus_tool", json!({}));
        assert_eq!(unknown_tool["result"]["isError"], true);
        assert!(
            unknown_tool["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown tool")
        );

        // Bad query -> isError: true with helpful hint
        let bad_query = call_tool(
            &engine,
            79,
            "s2_exec",
            json!({ "cmd": "system.service.inventory where status=running" }),
        );
        assert_eq!(bad_query["result"]["isError"], true);
        let err_text = bad_query["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            err_text.contains("hint") && err_text.contains("up | down"),
            "expected helpful hint in bad query error, got: {err_text}"
        );

        // Bad wire_query AST -> isError: true
        let bad_wq = call_tool(
            &engine,
            80,
            "s2_exec",
            json!({
                "resource": "system.service.inventory",
                "wire_query": { "filter": { "op": "not_a_real_op" } }
            }),
        );
        assert_eq!(bad_wq["result"]["isError"], true);
        assert!(
            bad_wq["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("invalid `wire_query`")
        );
    }
}
