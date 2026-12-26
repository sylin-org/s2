use crate::render;
use linqr_wire::WireQuery;
use s2_engine::{
    S2Command, S2Engine, S2Error, S2Response, WatchSpec, parse_command_str,
    parse_fleet_scope_prefix,
};
use s2_spec::{CanonicalDomain, PolicyVerb, TrustRing};
use serde_json::{Value, json};
use std::io::{self, BufRead, ErrorKind, Write};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "s2-semantic-substrate";
const SERVER_INSTRUCTIONS: &str = "Use s2_discover(mode='help'|'describe'|'ask') for cold zero-I/O schema/intent lookup, then s2_exec(cmd=...) for Shell-Native LINQ queries, host doctor audits, or --dry-run plans.";

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

/// Runtime safety options for the stdio MCP server (`s2 mcp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct McpOptions {
    /// When `true`, blocks live mutations via `s2_exec` (allowing `--dry-run` plans)
    /// and clamps capability policy writes/runs to `Off`.
    pub read_only: bool,
}

/// Pure, synchronous JSON-RPC 2.0 MCP message handler using default options.
#[cfg(test)]
pub fn handle_jsonrpc_message(engine: &S2Engine, raw_line: &str) -> Option<Value> {
    handle_jsonrpc_message_with_options(engine, raw_line, McpOptions::default())
}

/// Pure, synchronous JSON-RPC 2.0 MCP message handler with explicit [`McpOptions`].
///
/// Returns `None` for notifications (such as `notifications/initialized` or any
/// JSON-RPC 2.0 message omitting `id`), and `Some(Value)` containing a compact
/// JSON-RPC 2.0 response or error object for requests.
pub fn handle_jsonrpc_message_with_options(
    engine: &S2Engine,
    raw_line: &str,
    opts: McpOptions,
) -> Option<Value> {
    let val: Value = match serde_json::from_str(raw_line) {
        Ok(v) => v,
        Err(err) => {
            return Some(jsonrpc_error(
                Value::Null,
                ERR_PARSE,
                "Parse error",
                Some(json!(err.to_string())),
            ));
        }
    };

    let Some(obj) = val.as_object() else {
        return Some(jsonrpc_error(
            Value::Null,
            ERR_INVALID_REQUEST,
            "Invalid Request: expected JSON object",
            None,
        ));
    };

    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(jsonrpc_error(
            id.unwrap_or(Value::Null),
            ERR_INVALID_REQUEST,
            "Invalid Request: missing `method`",
            None,
        ));
    };

    // JSON-RPC 2.0 notifications carry no `id` and MUST NOT receive a response.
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
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            Some(jsonrpc_result(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": SERVER_INSTRUCTIONS
                }),
            ))
        }
        "ping" => Some(jsonrpc_result(id, json!({}))),
        "tools/list" => Some(jsonrpc_result(id, tools_list_payload(engine, opts.read_only))),
        "tools/call" => Some(handle_tools_call(engine, id, params, opts)),
        _ => Some(jsonrpc_error(
            id,
            ERR_METHOD_NOT_FOUND,
            "Method not found",
            Some(json!({ "method": method })),
        )),
    }
}

/// Runs the MCP JSON-RPC 2.0 server over `stdin`/`stdout` using newline-delimited frames
/// with explicit [`McpOptions`].
pub fn run_mcp_stdio_with_options(engine: &S2Engine, opts: McpOptions) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = stdin.lock();
    let mut writer = stdout.lock();
    run_mcp_io(engine, reader, &mut writer, opts)
}

fn run_mcp_io<R: BufRead, W: Write>(
    engine: &S2Engine,
    mut reader: R,
    writer: &mut W,
    opts: McpOptions,
) -> io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_jsonrpc_message_with_options(engine, trimmed, opts) {
            let encoded = serde_json::to_string(&response)
                .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
            if let Err(err) = writeln!(writer, "{encoded}") {
                if err.kind() == ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(err);
            }
            if let Err(err) = writer.flush() {
                if err.kind() == ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(err);
            }
        }
    }
}

fn tools_list_payload(engine: &S2Engine, read_only: bool) -> Value {
    json!({
        "tools": [
            {
                "name": "s2_discover",
                "description": "Cold zero-I/O S² discovery: help, domain schemas/enums, or intent lookup.",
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
                            "description": "Goal for mode=ask"
                        }
                    },
                    "required": ["mode"]
                }
            },
            {
                "name": "s2_exec",
                "_meta": {"s2/domains":engine.wire_domains()},
                "description": "Run a Shell-Native LINQ command (e.g. 'this', 'doctor', 'lan cards', 'service Spooler restart --dry-run') or structured wire_query.",
                "annotations": {
                    "readOnlyHint": read_only,
                    "destructiveHint": !read_only
                },
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "cmd": {
                            "type": "string",
                            "description": "Shell-Native LINQ command"
                        },
                        "domain": {
                            "type": "string",
                            "description": "Target domain for wire_query"
                        },
                        "point_key": {
                            "type": "string",
                            "description": "Optional O(1) key lookup"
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

fn handle_tools_call(
    engine: &S2Engine,
    id: Value,
    params: Option<&Value>,
    opts: McpOptions,
) -> Value {
    let Some(params_obj) = params.and_then(Value::as_object) else {
        return jsonrpc_error(
            id,
            ERR_INVALID_PARAMS,
            "Invalid params: expected object with `name`",
            None,
        );
    };

    let Some(name) = params_obj.get("name").and_then(Value::as_str) else {
        return jsonrpc_error(
            id,
            ERR_INVALID_PARAMS,
            "Invalid params: missing tool `name`",
            None,
        );
    };

    let empty_args = serde_json::Map::new();
    let args = match params_obj.get("arguments") {
        None | Some(Value::Null) => &empty_args,
        Some(Value::Object(map)) => map,
        Some(_) => {
            return jsonrpc_result(
                id,
                tool_error("invalid `arguments`: expected a JSON object"),
            );
        }
    };

    let result = match name {
        "s2_discover" => call_s2_discover(engine, args, opts.read_only),
        "s2_exec" => call_s2_exec(engine, args, opts),
        _ => tool_error(&format!(
            "unknown tool `{name}`; available tools: s2_discover, s2_exec"
        )),
    };

    jsonrpc_result(id, result)
}

fn call_s2_discover(engine: &S2Engine, args: &serde_json::Map<String, Value>, read_only: bool) -> Value {
    let Some(mode) = args.get("mode").and_then(Value::as_str) else {
        return tool_error(
            "missing required `mode` argument; expected one of: \"help\", \"describe\", \"ask\"",
        );
    };

    match mode.trim().to_ascii_lowercase().as_str() {
        "help" => tool_response(&S2Response::Help(engine.help())),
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
                return match engine.describe_namespace_for_caller(&path, s2_spec::TrustRing::Local, read_only) {
                    Ok(d) => tool_response(&S2Response::DescribeNamespace(d)),
                    Err(e) => tool_s2_error(&e),
                };
            }
            match domain_arg {
                Some(raw_domain) => match CanonicalDomain::parse(raw_domain) {
                    Some(cd) => match engine.discover_domain(cd) {
                        Ok(value) => tool_ok(value.to_string()),
                        Err(e) => tool_error(&e.to_string()),
                    },
                    None => tool_s2_error(&S2Error::UnknownDomain {
                        requested: raw_domain.to_owned(),
                    }),
                },
                None => tool_response(&S2Response::DescribeOverview(engine.describe_overview())),
            }
        }
        "ask" => {
            let Some(intent) = args
                .get("intent")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return tool_error(
                    "missing required `intent` argument for mode=\"ask\"; e.g. {\"mode\":\"ask\",\"intent\":\"gpu vram\"}",
                );
            };
            tool_response(&S2Response::Ask(engine.ask(intent)))
        }
        other => tool_error(&format!(
            "unsupported s2_discover mode `{other}`; expected one of: \"help\", \"describe\", \"ask\""
        )),
    }
}

fn command_contains_mutation(cmd: &S2Command) -> bool {
    match cmd {
        S2Command::ServiceAction { dry_run, .. }
        | S2Command::NamespaceSet { dry_run, .. }
        | S2Command::NamespaceRun { dry_run, .. } => !*dry_run,
        S2Command::Batch { clauses, .. } => clauses.iter().any(command_contains_mutation),
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            parse_command_str(stripped)
                .map(|inner| command_contains_mutation(&inner))
                .unwrap_or(false)
        }
        _ => false,
    }
}

fn check_local_mcp_policy(
    engine: &S2Engine,
    cmd: &S2Command,
    read_only: bool,
) -> Result<(), S2Error> {
    match cmd {
        S2Command::NamespaceGet { path, .. } => {
            engine.check_policy(&path.canonical, PolicyVerb::Read, TrustRing::Local, read_only)
        }
        S2Command::NamespaceSet { path, dry_run, .. } => {
            let verb = if *dry_run {
                PolicyVerb::Read
            } else {
                PolicyVerb::Write
            };
            engine.check_policy(&path.canonical, verb, TrustRing::Local, read_only)
        }
        S2Command::NamespaceRun { path, dry_run, .. } => {
            let verb = if *dry_run {
                PolicyVerb::Read
            } else {
                PolicyVerb::Run
            };
            engine.check_policy(&path.canonical, verb, TrustRing::Local, read_only)
        }
        S2Command::ServiceAction { dry_run, .. } => {
            if *dry_run {
                Ok(())
            } else {
                engine.check_policy("system.services", PolicyVerb::Write, TrustRing::Local, read_only)
            }
        }
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            if let Ok(inner) = parse_command_str(stripped) {
                check_local_mcp_policy(engine, &inner, read_only)
            } else {
                Ok(())
            }
        }
        S2Command::Batch { clauses, .. } => {
            for clause in clauses {
                check_local_mcp_policy(engine, clause, read_only)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn call_s2_exec(
    engine: &S2Engine,
    args: &serde_json::Map<String, Value>,
    opts: McpOptions,
) -> Value {
    let cmd = args
        .get("cmd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(cmd_str) = cmd {
        let parsed = match parse_command_str(cmd_str) {
            Ok(c) => c,
            Err(err) => return tool_s2_error(&err),
        };
        if opts.read_only && command_contains_mutation(&parsed) {
            return tool_error(
                "mutations are disabled in read-only MCP mode (`s2 mcp --read-only`). Append `--dry-run` to preview the mutation plan without modifying host state.",
            );
        }
        if let Err(err) = check_local_mcp_policy(engine, &parsed, opts.read_only) {
            return tool_s2_error(&err);
        }
        return match engine.for_caller(TrustRing::Local, opts.read_only).execute_command(parsed) {
            Ok(resp) => finish_exec_response(resp),
            Err(err) => tool_s2_error(&err),
        };
    }

    let domain_arg = args
        .get("domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(raw_domain) = domain_arg else {
        return tool_error(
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
                return tool_error(&format!(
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
        return match engine.execute_resource_query(raw_domain, wire_query, point_key, false, s2_spec::TrustRing::Local, opts.read_only) {
            Ok(resp) => finish_exec_response(resp),
            Err(err) => tool_s2_error(&err),
        };
    }
    let Some(domain) = CanonicalDomain::parse(raw_domain) else {
        return tool_s2_error(&S2Error::UnknownDomain {
            requested: raw_domain.to_owned(),
        });
    };

    match engine.for_caller(TrustRing::Local, opts.read_only).execute_wire_query(domain, wire_query, point_key) {
        Ok(resp) => finish_exec_response(resp),
        Err(err) => tool_s2_error(&err),
    }
}

fn finish_exec_response(resp: S2Response) -> Value {
    if let Some(spec) = find_watch_spec(&resp) {
        return tool_error(&watch_guidance_message(spec));
    }
    tool_response(&resp)
}

fn find_watch_spec(resp: &S2Response) -> Option<&WatchSpec> {
    match resp {
        S2Response::WatchRequired(spec) => Some(spec),
        S2Response::Batch { results, .. } => results.iter().find_map(find_watch_spec),
        _ => None,
    }
}

fn watch_guidance_message(spec: &WatchSpec) -> String {
    let domain = spec.domain.name();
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

fn tool_response(resp: &S2Response) -> Value {
    match serde_json::to_string(resp) {
        Ok(text) => tool_ok(text),
        Err(err) => tool_error(&format!("failed to serialize S² response: {err}")),
    }
}

fn tool_s2_error(err: &S2Error) -> Value {
    tool_error(&render::render_error(err, true, true))
}

fn tool_ok(text: String) -> Value {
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

fn tool_error(message: &str) -> Value {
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

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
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
    use s2_engine::FixtureAdapter;
    use std::io::Cursor;
    use std::sync::Arc;

    fn fixture_engine() -> S2Engine {
        S2Engine::new(Arc::new(FixtureAdapter))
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
        assert_eq!(resp["result"]["isError"], false, "unexpected tool error: {resp}");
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
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "0.1.0" }
            }
        });
        let init_resp = handle_jsonrpc_message(&engine, &init_req.to_string()).unwrap();
        assert_eq!(init_resp["jsonrpc"], "2.0");
        assert_eq!(init_resp["id"], 1);
        assert_eq!(init_resp["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init_resp["result"]["capabilities"], json!({ "tools": {} }));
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
            &engine, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            McpOptions { read_only: true },
        ).unwrap();
        let exec = &response["result"]["tools"][1];
        assert_eq!(exec["annotations"]["readOnlyHint"], true);
        assert!(exec["_meta"]["s2/domains"].as_array().unwrap().contains(&json!("services")));
        let schema = extract_tool_json(&call_tool(&engine, 2, "s2_discover",
            json!({"mode":"describe", "domain":"services"})));
        assert!(schema["wire_tool"]["inputSchema"]["x-linqr-entity"]["properties"]["id"].is_object());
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
            serialized.len() < 1400,
            "tools/list schema too large ({} bytes): {serialized}",
            serialized.len()
        );
        assert_eq!(tools[0]["annotations"]["readOnlyHint"], true);
        assert_eq!(tools[0]["annotations"]["destructiveHint"], false);
        assert_eq!(tools[1]["annotations"]["readOnlyHint"], false);
        assert_eq!(tools[1]["annotations"]["destructiveHint"], true);

        // Read-only mode flips s2_exec annotations and blocks live mutations while allowing --dry-run
        let ro_opts = McpOptions { read_only: true };
        let ro_list = handle_jsonrpc_message_with_options(
            &engine,
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/list"}"#,
            ro_opts,
        )
        .unwrap();
        assert_eq!(ro_list["result"]["tools"][1]["annotations"]["readOnlyHint"], true);
        assert_eq!(ro_list["result"]["tools"][1]["annotations"]["destructiveHint"], false);

        let ro_mutate = handle_jsonrpc_message_with_options(
            &engine,
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"service Spooler restart"}}}"#,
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
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"service Spooler restart --dry-run"}}}"#,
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
            json!({ "mode": "describe", "domain": "services" }),
        );
        let svc = extract_tool_json(&svc_resp);
        assert_eq!(svc["kind"], "describe_domain");
        assert_eq!(svc["domain"], "services");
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
        assert_eq!(matches[0]["cli"], "s2 memory where medium=vram");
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

        // Shell-Native LINQ: services where status=up (and backwards-compatible `this services ...`)
        for cmd in ["services where status=up", "this services where status=up"] {
            let svc_resp = call_tool(&engine, 2, "s2_exec", json!({ "cmd": cmd }));
            let svc = extract_tool_json(&svc_resp);
            assert_eq!(svc["kind"], "query_result");
            assert_eq!(svc["domain"], "services");
            assert_eq!(svc["count"], 3);
        }

        // Shell-Native LINQ: dry-run service stop with blast radius
        let mut_resp = call_tool(
            &engine,
            3,
            "s2_exec",
            json!({ "cmd": "service RpcSs stop --dry-run" }),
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
                "domain": "services",
                "wire_query": {
                    "filter": { "field": "status", "op": "eq", "value": "up" },
                    "order_by": [{ "field": "id", "dir": "desc" }],
                    "select": ["id", "status"]
                }
            }),
        );
        let wq = extract_tool_json(&wq_resp);
        assert_eq!(wq["kind"], "query_result");
        assert_eq!(wq["domain"], "services");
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
                "domain": "services",
                "point_key": "EventLog"
            }),
        );
        let pk = extract_tool_json(&pk_resp);
        assert_eq!(pk["kind"], "query_result");
        assert_eq!(pk["count"], 1);
        assert_eq!(pk["rows"][0]["id"], "EventLog");

        // Watch command returns clean request/response guidance as tool error
        let watch_resp = call_tool(
            &engine,
            6,
            "s2_exec",
            json!({ "cmd": "watch services where status=up" }),
        );
        assert_eq!(watch_resp["result"]["isError"], true);
        let watch_msg = watch_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(watch_msg.contains("s2 watch services"));
        assert!(watch_msg.contains("/api/v1/s2?c=watch%20services"));
    }

    #[test]
    fn jsonrpc_and_tool_error_cases() {
        let engine = fixture_engine();

        // Malformed JSON -> -32700
        let parse_err = handle_jsonrpc_message(&engine, "{not-valid-json").unwrap();
        assert_eq!(parse_err["jsonrpc"], "2.0");
        assert_eq!(parse_err["id"], Value::Null);
        assert_eq!(parse_err["error"]["code"], ERR_PARSE);

        // Unknown method -> -32601
        let unknown_method = handle_jsonrpc_message(
            &engine,
            r#"{"jsonrpc":"2.0","id":77,"method":"resources/list"}"#,
        )
        .unwrap();
        assert_eq!(unknown_method["id"], 77);
        assert_eq!(unknown_method["error"]["code"], ERR_METHOD_NOT_FOUND);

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
            json!({ "cmd": "services where status=running" }),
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
                "domain": "services",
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

    #[test]
    fn stdio_loop_ignores_blank_lines_and_notifications_and_emits_compact_ndjson() {
        let engine = fixture_engine();
        let input = concat!(
            "\n",
            "   \n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "\n"
        );
        let mut output = Vec::new();
        run_mcp_io(
            &engine,
            Cursor::new(input.as_bytes()),
            &mut output,
            McpOptions::default(),
        )
        .unwrap();

        let rendered = String::from_utf8(output).unwrap();
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 2, "expected exactly 2 response lines: {rendered}");

        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["id"], 1);
        assert_eq!(first["result"]["serverInfo"]["name"], "s2-semantic-substrate");

        let second: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["id"], 2);
        assert_eq!(second["result"], json!({}));
    }

    #[test]
    fn s2_05_six_peer_synthetic_workload_demo_cli_and_mcp_parity_plus_offline_flip() {
        use s2_engine::{
            FleetProvider, WorkloadDecision, WorkloadReasonCode, WorkloadRecommendationReport,
        };
        use s2_spec::{
            AnomalyFinding, AnomalySeverity, BusFamily, CardHealth, CardMode, CardTrust,
            CoverageState, DoctorReport, FleetFailureKind, MachineCard, MemoryEvidence,
            MemoryMeasurementKind, MemoryMedium, MemoryPool, ObservationCoverage,
            RawMemoryPoolAtom, RawStorageVolumeAtom, SourceObservation, StorageVolume,
            VersionedWireQuery,
        };
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        struct SixPeerSyntheticFleet {
            peer_a_offline: Arc<AtomicBool>,
            peer_f_queries: Arc<AtomicUsize>,
            peer_d_queries: Arc<AtomicUsize>,
            mutation_attempts: Arc<AtomicUsize>,
        }

        impl SixPeerSyntheticFleet {
            fn now_ms() -> u64 {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
            }

            fn card(
                id: &str,
                trust: CardTrust,
                gpu: &str,
                vram_mb: u64,
                cores: u64,
                health: CardHealth,
            ) -> MachineCard {
                MachineCard {
                    id: id.into(),
                    address: "192.168.10.20".into(),
                    port: 7722,
                    os: "Linux".into(),
                    distro: "CachyOS".into(),
                    arch: "x86_64".into(),
                    init: "systemd".into(),
                    mode: CardMode::Ro,
                    cpu_brand: "AMD Ryzen 9".into(),
                    cpu_cores: cores,
                    cpu_threads: cores * 2,
                    dram_mb: 32 * 1024,
                    gpu: gpu.into(),
                    vram_mb,
                    storage_gb: 512,
                    storage_buses: vec!["nvme".into()],
                    caps: vec!["systemd".into(), "nvidia_smi".into()],
                    health,
                    anomalies: u64::from(health == CardHealth::Attention),
                    coverage: CoverageState::Available,
                    trust,
                    https_url: format!("https://s2.{id}.internal"),
                }
            }

            fn dram(total_gib: u64, free_gib: u64) -> MemoryPool {
                MemoryPool::from_measured(
                    RawMemoryPoolAtom {
                        id: "dram-system".into(),
                        name: "System Physical DRAM".into(),
                        medium: MemoryMedium::dram,
                        adapter: "system".into(),
                        total_mb: total_gib * 1024,
                        used_mb: (total_gib - free_gib) * 1024,
                        available_mb: free_gib * 1024,
                    },
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:proc_meminfo".into(),
                        reported_free_mb: Some(free_gib * 1024),
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                )
            }

            fn vram(idx: usize, adapter: &str, total_gib: u64, free_gib: u64) -> MemoryPool {
                MemoryPool::from_measured(
                    RawMemoryPoolAtom {
                        id: format!("vram-gpu-{idx}"),
                        name: format!("{adapter} Dedicated VRAM"),
                        medium: MemoryMedium::vram,
                        adapter: adapter.into(),
                        total_mb: total_gib * 1024,
                        used_mb: (total_gib - free_gib) * 1024,
                        available_mb: free_gib * 1024,
                    },
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::direct_free,
                        measurement_source: "linux:nvidia-smi".into(),
                        reported_free_mb: Some(free_gib * 1024),
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                )
            }

            fn storage(free_gib: u64) -> StorageVolume {
                StorageVolume::from_atom(RawStorageVolumeAtom {
                    id: "root".into(),
                    mount: "/".into(),
                    label: "root".into(),
                    filesystem: "ext4".into(),
                    bus: BusFamily::nvme,
                    removable: false,
                    readonly: false,
                    total_mb: 500 * 1024,
                    available_mb: free_gib * 1024,
                })
            }

            fn memory_response(pools: Vec<MemoryPool>) -> S2Response {
                let rows: Vec<Value> = pools
                    .into_iter()
                    .map(|p| serde_json::to_value(p).unwrap())
                    .collect();
                S2Response::QueryResult {
                    domain: "memory".into(),
                    archetype: "pool_and_claims".into(),
                    count: rows.len(),
                    total_unfiltered: rows.len(),
                    rows,
                    details: true,
                    evidence: None,
                    applied_wire_query: WireQuery::default(),
                }
            }

            fn storage_response(vols: Vec<StorageVolume>) -> S2Response {
                let rows: Vec<Value> = vols
                    .into_iter()
                    .map(|v| serde_json::to_value(v).unwrap())
                    .collect();
                S2Response::QueryResult {
                    domain: "storage".into(),
                    archetype: "pool_and_claims".into(),
                    count: rows.len(),
                    total_unfiltered: rows.len(),
                    rows,
                    details: true,
                    evidence: None,
                    applied_wire_query: WireQuery::default(),
                }
            }

            fn query_domain(
                &self,
                peer: &MachineCard,
                domain: &str,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                if peer.id == "peer-f" {
                    self.peer_f_queries.fetch_add(1, Ordering::SeqCst);
                }
                if peer.id == "peer-d" {
                    self.peer_d_queries.fetch_add(1, Ordering::SeqCst);
                }
                if domain.contains("service ") || domain.contains("set ") || domain.contains("run ") {
                    self.mutation_attempts.fetch_add(1, Ordering::SeqCst);
                }

                match peer.id.as_str() {
                    "peer-a" => {
                        if self.peer_a_offline.load(Ordering::SeqCst) {
                            return Err((
                                FleetFailureKind::Timeout,
                                "peer-a live refresh timed out (offline)".into(),
                            ));
                        }
                        match domain {
                            "memory" => Ok(Self::memory_response(vec![
                                Self::dram(32, 24),
                                Self::vram(0, "RTX 4090", 24, 18),
                            ])),
                            "storage" => Ok(Self::storage_response(vec![Self::storage(120)])),
                            "doctor" => Ok(S2Response::Doctor(DoctorReport {
                                hostname: "peer-a".into(),
                                health: CardHealth::Attention,
                                coverage: ObservationCoverage::from_sources(vec![
                                    SourceObservation::available("audio", "pipewire", 1, Self::now_ms(), None),
                                ]),
                                total_checks_evaluated: 1,
                                anomaly_count: 1,
                                findings: vec![AnomalyFinding {
                                    domain: "audio".into(),
                                    entity_id: "mic-0".into(),
                                    code: "AUDIO_DEVICE_MUTED".into(),
                                    severity: AnomalySeverity::advisory,
                                    summary: "Unrelated USB microphone muted".into(),
                                    inspect_cmd: "s2 audio.devices.recording".into(),
                                }],
                            })),
                            other => Err((FleetFailureKind::QueryError, format!("unexpected domain `{other}`"))),
                        }
                    }
                    "peer-b" => match domain {
                        "memory" => Ok(Self::memory_response(vec![
                            Self::dram(32, 24),
                            Self::vram(0, "RTX 4090", 24, 6),
                        ])),
                        "storage" => Ok(Self::storage_response(vec![Self::storage(80)])),
                        other => Err((FleetFailureKind::QueryError, format!("unexpected domain `{other}`"))),
                    },
                    "peer-c" => match domain {
                        "memory" => Ok(Self::memory_response(vec![
                            Self::dram(32, 24),
                            Self::vram(0, "RTX 3070 #0", 8, 8),
                            Self::vram(1, "RTX 3070 #1", 8, 8),
                        ])),
                        "storage" => Ok(Self::storage_response(vec![Self::storage(90)])),
                        other => Err((FleetFailureKind::QueryError, format!("unexpected domain `{other}`"))),
                    },
                    "peer-d" => match domain {
                        "memory" => Ok(Self::memory_response(vec![Self::dram(32, 24)])),
                        "storage" => Ok(Self::storage_response(vec![Self::storage(200)])),
                        other => Err((FleetFailureKind::QueryError, format!("unexpected domain `{other}`"))),
                    },
                    "peer-e" => Err((
                        FleetFailureKind::Timeout,
                        "peer-e refresh timed out after 5s".into(),
                    )),
                    "peer-f" => Ok(Self::memory_response(vec![
                        Self::dram(32, 24),
                        Self::vram(0, "RTX 4090", 24, 22),
                    ])),
                    other => Err((FleetFailureKind::Unreachable, format!("unknown peer `{other}`"))),
                }
            }
        }

        impl FleetProvider for SixPeerSyntheticFleet {
            fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
                Ok(vec![
                    Self::card("peer-a", CardTrust::Verified, "RTX 4090", 24 * 1024, 8, CardHealth::Attention),
                    Self::card("peer-b", CardTrust::Verified, "RTX 4090", 24 * 1024, 8, CardHealth::Ok),
                    Self::card("peer-c", CardTrust::Verified, "Dual RTX 3070", 16 * 1024, 8, CardHealth::Ok),
                    Self::card("peer-d", CardTrust::Verified, "none", 0, 16, CardHealth::Ok),
                    Self::card("peer-e", CardTrust::Verified, "RTX 4090", 24 * 1024, 8, CardHealth::Ok),
                    Self::card("peer-f", CardTrust::Ambient, "RTX 4090", 24 * 1024, 16, CardHealth::Ok),
                ])
            }

            fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
                self.query_domain(peer, cmd.trim())
                    .map_err(|(_, msg)| S2Error::Adapter(msg))
            }

            fn supports_wire_query(&self) -> bool {
                true
            }

            fn remote_wire_query(
                &self,
                peer: &MachineCard,
                req: &VersionedWireQuery,
            ) -> Result<S2Response, (FleetFailureKind, String)> {
                self.query_domain(peer, &req.domain)
            }

            fn peer_last_observed_ms(&self, peer: &MachineCard) -> Option<u64> {
                let now = Self::now_ms();
                match peer.id.as_str() {
                    "peer-e" => Some(now.saturating_sub(300_000)),
                    "peer-a" if self.peer_a_offline.load(Ordering::SeqCst) => {
                        Some(now.saturating_sub(300_000))
                    }
                    _ => Some(now.saturating_sub(2_000)),
                }
            }
        }

        let peer_a_offline = Arc::new(AtomicBool::new(false));
        let peer_f_queries = Arc::new(AtomicUsize::new(0));
        let peer_d_queries = Arc::new(AtomicUsize::new(0));
        let mutation_attempts = Arc::new(AtomicUsize::new(0));

        let fleet = Arc::new(SixPeerSyntheticFleet {
            peer_a_offline: Arc::clone(&peer_a_offline),
            peer_f_queries: Arc::clone(&peer_f_queries),
            peer_d_queries: Arc::clone(&peer_d_queries),
            mutation_attempts: Arc::clone(&mutation_attempts),
        });
        let engine = S2Engine::with_fleet(Arc::new(FixtureAdapter), fleet);

        let cmd = "lan/all suitable inference vram=12GiB ram=16GiB";

        // 1. CLI execution path
        let cli_resp = engine.execute_str(cmd).expect("cli workload recommend ok");
        let rendered = render::render_response(&cli_resp);
        assert!(rendered.contains("WORKLOAD RECOMMENDATION (inference, target=all, read-only)"));
        assert!(rendered.contains("RECOMMENDED: peer-a"));
        assert!(rendered.contains("AUDIO_DEVICE_MUTED"));

        let cli_report: WorkloadRecommendationReport = match &cli_resp {
            S2Response::WorkloadRecommendation(r) => r.clone(),
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        // 2. MCP execution path (2-tool s2_exec)
        let mcp_env = call_tool(&engine, 101, "s2_exec", json!({ "cmd": cmd }));
        let mcp_val = extract_tool_json(&mcp_env);
        assert_eq!(mcp_val["kind"], "workload_recommendation");
        let mcp_resp: S2Response = serde_json::from_value(mcp_val).unwrap();
        let mcp_report: WorkloadRecommendationReport = match mcp_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        // Parity: exact same recommended_host, decisions, and reason_codes across all 6 peers!
        assert!(cli_report.read_only);
        assert!(mcp_report.read_only);
        assert_eq!(cli_report.recommended_host.as_deref(), Some("peer-a"));
        assert_eq!(mcp_report.recommended_host, cli_report.recommended_host);

        let extract_matrix = |r: &WorkloadRecommendationReport| {
            r.candidates
                .iter()
                .map(|c| (c.host.clone(), c.decision, c.reason_codes.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(extract_matrix(&cli_report), extract_matrix(&mcp_report));

        fn by_host<'a>(
            r: &'a WorkloadRecommendationReport,
            h: &str,
        ) -> &'a s2_engine::WorkloadCandidateEvaluation {
            r.candidates
                .iter()
                .find(|c| c.host == h)
                .unwrap_or_else(|| panic!("missing peer {h}"))
        }
        assert_eq!(by_host(&cli_report, "peer-a").decision, WorkloadDecision::Recommend);
        assert_eq!(
            by_host(&cli_report, "peer-a").reason_codes,
            vec![
                WorkloadReasonCode::EligibleBestCandidate,
                WorkloadReasonCode::PowerUnknown,
                WorkloadReasonCode::UnrelatedHealthWarningNoted,
            ]
        );
        assert_eq!(by_host(&cli_report, "peer-b").decision, WorkloadDecision::Busy);
        assert_eq!(
            by_host(&cli_report, "peer-b").reason_codes,
            vec![WorkloadReasonCode::VramCurrentlyBusy]
        );
        assert_eq!(
            by_host(&cli_report, "peer-c").decision,
            WorkloadDecision::InsufficientPerDevice
        );
        assert_eq!(
            by_host(&cli_report, "peer-c").reason_codes,
            vec![WorkloadReasonCode::InsufficientPerDeviceVram]
        );
        assert_eq!(by_host(&cli_report, "peer-d").decision, WorkloadDecision::Unsupported);
        assert_eq!(
            by_host(&cli_report, "peer-d").reason_codes,
            vec![WorkloadReasonCode::NoCompatibleAccelerator]
        );
        assert_eq!(by_host(&cli_report, "peer-e").decision, WorkloadDecision::Unknown);
        assert_eq!(
            by_host(&cli_report, "peer-e").reason_codes,
            vec![WorkloadReasonCode::EvidenceStaleRefreshTimedOut]
        );
        assert_eq!(by_host(&cli_report, "peer-f").decision, WorkloadDecision::Excluded);
        assert_eq!(
            by_host(&cli_report, "peer-f").reason_codes,
            vec![WorkloadReasonCode::TrustPolicyUnverified]
        );

        // Zero remote queries to unverified Peer F or GPU-absent Peer D during inference!
        assert_eq!(peer_f_queries.load(Ordering::SeqCst), 0);
        assert_eq!(peer_d_queries.load(Ordering::SeqCst), 0);
        assert_eq!(mutation_attempts.load(Ordering::SeqCst), 0);

        // 3. Flip Peer A offline -> BOTH CLI and MCP return recommended_host == None!
        peer_a_offline.store(true, Ordering::SeqCst);

        let cli_off_resp = engine.execute_str(cmd).expect("cli offline recommend ok");
        let rendered_off = render::render_response(&cli_off_resp);
        assert!(rendered_off.contains("RECOMMENDED: NONE (no eligible candidate)"));
        let cli_off_report = match cli_off_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        let mcp_off_env = call_tool(&engine, 102, "s2_exec", json!({ "cmd": cmd }));
        let mcp_off_resp: S2Response = serde_json::from_value(extract_tool_json(&mcp_off_env)).unwrap();
        let mcp_off_report = match mcp_off_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };

        assert_eq!(cli_off_report.recommended_host, None);
        assert_eq!(mcp_off_report.recommended_host, None);
        assert_eq!(extract_matrix(&cli_off_report), extract_matrix(&mcp_off_report));
        assert_eq!(by_host(&cli_off_report, "peer-a").decision, WorkloadDecision::Unknown);
        assert_eq!(
            by_host(&cli_off_report, "peer-a").reason_codes,
            vec![WorkloadReasonCode::EvidenceStaleRefreshTimedOut]
        );
        assert_eq!(peer_f_queries.load(Ordering::SeqCst), 0);
        assert_eq!(mutation_attempts.load(Ordering::SeqCst), 0);

        // 4. Verify `encoding` and `build` profiles on the same contract!
        // Encoding with vram=4GiB: Peer A is offline, Peer B has 6 GiB free, Peer C has 8 GiB free -> Peer C wins!
        let enc_resp = engine
            .execute_str("lan/all suitable encoding vram=4GiB ram=16GiB")
            .expect("encoding recommend ok");
        let enc_report = match enc_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };
        assert_eq!(enc_report.recommended_host.as_deref(), Some("peer-c"));
        assert_eq!(by_host(&enc_report, "peer-c").decision, WorkloadDecision::Recommend);
        assert_eq!(by_host(&enc_report, "peer-b").decision, WorkloadDecision::Eligible);
        assert_eq!(by_host(&enc_report, "peer-d").decision, WorkloadDecision::Unsupported);
        assert_eq!(by_host(&enc_report, "peer-f").decision, WorkloadDecision::Excluded);

        // Build with cores=8 ram=16GiB disk=20GiB: Peer D (no GPU, 16 cores, 200 GiB disk) wins!
        let build_resp = engine
            .execute_str("lan/all suitable build cores=8 ram=16GiB disk=20GiB")
            .expect("build recommend ok");
        let build_report = match build_resp {
            S2Response::WorkloadRecommendation(r) => r,
            other => panic!("expected WorkloadRecommendation, got {other:?}"),
        };
        assert_eq!(build_report.recommended_host.as_deref(), Some("peer-d"));
        assert_eq!(by_host(&build_report, "peer-d").decision, WorkloadDecision::Recommend);
        assert_eq!(by_host(&build_report, "peer-f").decision, WorkloadDecision::Excluded);
        assert_eq!(peer_f_queries.load(Ordering::SeqCst), 0);
        assert!(peer_d_queries.load(Ordering::SeqCst) > 0);
        assert_eq!(mutation_attempts.load(Ordering::SeqCst), 0);
    }
}
