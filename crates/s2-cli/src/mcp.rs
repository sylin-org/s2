use crate::render;
use linqr_wire::WireQuery;
use s2_engine::{S2Engine, S2Error, S2Response, WatchSpec};
use s2_spec::CanonicalDomain;
use serde_json::{Value, json};
use std::io::{self, BufRead, ErrorKind, Write};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "s2-semantic-substrate";
const SERVER_INSTRUCTIONS: &str = "Use s2_discover(mode='help'|'describe'|'ask') for cold zero-I/O schema/intent lookup, then s2_exec(cmd=...) for Shell-Native LINQ queries, host doctor audits, or --dry-run plans.";

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

/// Pure, synchronous JSON-RPC 2.0 MCP message handler.
///
/// Returns `None` for notifications (such as `notifications/initialized` or any
/// JSON-RPC 2.0 message omitting `id`), and `Some(Value)` containing a compact
/// JSON-RPC 2.0 response or error object for requests.
pub fn handle_jsonrpc_message(engine: &S2Engine, raw_line: &str) -> Option<Value> {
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
        "tools/list" => Some(jsonrpc_result(id, tools_list_payload())),
        "tools/call" => Some(handle_tools_call(engine, id, params)),
        _ => Some(jsonrpc_error(
            id,
            ERR_METHOD_NOT_FOUND,
            "Method not found",
            Some(json!({ "method": method })),
        )),
    }
}

/// Runs the MCP JSON-RPC 2.0 server over `stdin`/`stdout` using newline-delimited frames.
///
/// Blank lines are ignored, each response is written as a single compact JSON line
/// followed by `\n` and immediately flushed, and EOF or `BrokenPipe` exits cleanly.
pub fn run_mcp_stdio(engine: &S2Engine) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = stdin.lock();
    let mut writer = stdout.lock();
    run_mcp_io(engine, reader, &mut writer)
}

fn run_mcp_io<R: BufRead, W: Write>(
    engine: &S2Engine,
    mut reader: R,
    writer: &mut W,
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
        if let Some(response) = handle_jsonrpc_message(engine, trimmed) {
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

fn tools_list_payload() -> Value {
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

fn handle_tools_call(engine: &S2Engine, id: Value, params: Option<&Value>) -> Value {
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
        "s2_discover" => call_s2_discover(engine, args),
        "s2_exec" => call_s2_exec(engine, args),
        _ => tool_error(&format!(
            "unknown tool `{name}`; available tools: s2_discover, s2_exec"
        )),
    };

    jsonrpc_result(id, result)
}

fn call_s2_discover(engine: &S2Engine, args: &serde_json::Map<String, Value>) -> Value {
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

            match domain_arg {
                Some(raw_domain) => match CanonicalDomain::parse(raw_domain) {
                    Some(cd) => tool_response(&S2Response::DescribeDomain(
                        engine.describe_domain(cd),
                    )),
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

fn call_s2_exec(engine: &S2Engine, args: &serde_json::Map<String, Value>) -> Value {
    let cmd = args
        .get("cmd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(cmd_str) = cmd {
        return match engine.execute_str(cmd_str) {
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

    let Some(domain) = CanonicalDomain::parse(raw_domain) else {
        return tool_s2_error(&S2Error::UnknownDomain {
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
                return tool_error(&format!(
                    "invalid `wire_query` JSON AST: {err}. Hint: inspect fields via s2_discover(mode=\"describe\", domain=\"{}\") or pass a Shell-Native LINQ string via `cmd`.",
                    domain.name()
                ));
            }
        },
    };

    match engine.execute_wire_query(domain, wire_query, point_key) {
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
         Use CLI `s2 watch {target} ...` for NDJSON streaming, `GET /api/watch/{domain}` (SSE via `s2 serve`), \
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
        assert!(watch_msg.contains("/api/watch/services"));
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
        run_mcp_io(&engine, Cursor::new(input.as_bytes()), &mut output).unwrap();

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
}
