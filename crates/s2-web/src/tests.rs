use super::*;
use crate::console_ui::{APP_JS, INDEX_HTML, MASCOT_PNG, STYLES_CSS};
use crate::routes::percent_encode_query_component;
use axum::http::{HeaderMap, header};
use futures_util::StreamExt;
use linqr_codec::wire::{cbor, protobuf};
use linqr_wire::WireQuery;
use s2_engine::{S2Command, S2Response, parse_command_str};
use s2_spec::{KoiSpaceSummary, NamespaceValue, ResourcePath, StreamEventKind};
use serde_json::Value;
use std::collections::BTreeMap;

use s2_engine::{FixtureAdapter, FixtureFleetProvider, parse_domain_query_str};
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
    spawn_router(build_router_with_options(engine, opts)).await
}

async fn spawn_router(app: axum::Router) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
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
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    spawn_server(engine, ServeOptions::default()).await
}

async fn spawn_fleet_server(opts: ServeOptions) -> TestServer {
    let engine = Arc::new(S2Engine::isolated_with_fleet(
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
    let has_custom_host = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let mut req = if has_custom_host {
        format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n")
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n")
    };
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

fn s2_get_url(cmd: &str) -> String {
    format!("/api/v1/s2?c={}", percent_encode_query_component(cmd))
}

fn s2_get_url_with(cmd: &str, extra_params: &str) -> String {
    format!(
        "/api/v1/s2?c={}&{extra_params}",
        percent_encode_query_component(cmd)
    )
}

#[tokio::test]
async fn root_content_negotiation_json_manifest_and_html_console() {
    let srv = spawn_fixture_server().await;

    // 1. Accept: application/json -> Discovery Manifest (strictly single-flow /api/v1/*)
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
    let eps = manifest["endpoints"].as_object().expect("endpoints object");
    assert_eq!(
        eps.len(),
        10,
        "expected strictly 10 single-flow endpoints: {eps:?}"
    );
    assert!(eps["GET /"].is_string());
    assert!(eps["GET /api/v1/s2?c=<cmd>"].is_string());
    assert!(eps["POST /api/v1/s2"].is_string());
    assert!(eps["GET /api/v1/policy"].is_string());
    assert!(eps["PUT /api/v1/policy"].is_string());
    assert!(eps["GET /api/v1/tile/{target}"].is_string());
    assert!(eps["GET /api/v1/koi"].is_string());
    assert!(eps["GET /api/v1/codec"].is_string());
    assert!(eps["GET /api/v1/proto/{resource}"].is_string());
    assert!(eps["POST /mcp"].is_string());
    assert!(manifest["linq_grammar"].as_str().unwrap().contains("where"));
    assert!(
        manifest["next_step"]
            .as_str()
            .unwrap()
            .contains("/api/v1/s2")
    );

    // Verify ablated legacy routes return 404
    let old_route = |suffix: &str| format!("/api{suffix}");
    for suffix in [
        "",
        "/help",
        "/describe",
        "/this",
        "/this/card",
        "/lan/cards",
        "/policy",
        "/koi",
        "/watch/services",
    ] {
        let legacy = old_route(suffix);
        let res = http_request(srv.addr, "GET", &legacy, &[], None).await;
        assert_eq!(
            res.status, 404,
            "expected ablated route `{legacy}` to return 404"
        );
    }
    let legacy_exec = http_request(
        srv.addr,
        "POST",
        &old_route("/exec"),
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"card"}"#),
    )
    .await;
    assert_eq!(
        legacy_exec.status, 404,
        "expected the old command endpoint to return 404"
    );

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
    assert!(html_res.body.contains("data-cmd=\"card\""));
    assert!(html_res.body.contains("data-cmd=\"peer.inventory\""));
    assert!(
        html_res
            .body
            .contains("data-cmd=\"peer.inventory where dram_mb lt 8192 count\"")
    );
    assert!(html_res.body.contains("data-cmd=\"fleet/all doctor\""));
    assert!(
        html_res
            .body
            .contains("data-cmd=\"system.device.inventory where bus.bottlenecked\"")
    );
    assert!(
        html_res
            .body
            .contains("data-cmd=\"system.device.inventory having exports where domain=storage\"")
    );
    assert!(
        html_res.body.contains(
            "data-cmd=\"system.service.inventory where status=up and exposure=wildcard\""
        )
    );
    assert!(
        html_res.body.contains(
            "data-cmd=\"system.service.inventory having dependencies where target=RpcSs\""
        )
    );
}

#[tokio::test]
async fn ui_static_assets_served_with_expected_content_types() {
    let srv = spawn_fixture_server().await;

    let text_assets = [
        (
            "/ui/styles.css",
            "text/css; charset=utf-8",
            "--argb: 251, 146, 60;",
        ),
        (
            "/ui/kit/kit.css",
            "text/css; charset=utf-8",
            ".density-compact",
        ),
        (
            "/ui/kit/settings.js",
            "text/javascript; charset=utf-8",
            "s2.screen",
        ),
        (
            "/ui/app.js",
            "text/javascript; charset=utf-8",
            "renderAnsiConsoleTerminal",
        ),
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
        png_res
            .body_bytes
            .starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "expected valid PNG magic signature"
    );
    assert_eq!(png_res.body_bytes.len(), MASCOT_PNG.len());
}

#[tokio::test]
async fn help_describe_and_ask_cold_discovery_routes() {
    let srv = spawn_fixture_server().await;

    // GET /api/v1/s2?c=help
    let help_res = http_request(srv.addr, "GET", &s2_get_url("help"), &[], None).await;
    assert_eq!(help_res.status, 200);
    let v: Value = serde_json::from_str(&help_res.body).unwrap();
    assert_eq!(v["kind"], "help");
    assert_eq!(v["name"], "s2");

    // GET /api/v1/s2?c=describe
    let ov_res = http_request(srv.addr, "GET", &s2_get_url("describe"), &[], None).await;
    assert_eq!(ov_res.status, 200);
    let ov: Value = serde_json::from_str(&ov_res.body).unwrap();
    assert_eq!(ov["kind"], "describe_overview");
    assert_eq!(ov["adapter"], "fixture/windows-sim");
    assert!(ov["domains"].as_array().unwrap().len() >= 9);

    // GET /api/v1/s2?c=describe%20services
    let svc_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("describe system.service.inventory"),
        &[],
        None,
    )
    .await;
    assert_eq!(svc_res.status, 200);
    let desc: Value = serde_json::from_str(&svc_res.body).unwrap();
    assert_eq!(desc["kind"], "describe_domain");
    assert_eq!(desc["domain"], "system.service.inventory");
    assert_eq!(desc["verbs"].as_array().unwrap().len(), 5);
    assert!(desc["json_schema"].is_object());

    // Unknown resources report a parse error with a next command.
    let missing = http_request(
        srv.addr,
        "GET",
        &s2_get_url("describe nonexistent"),
        &[],
        None,
    )
    .await;
    assert_eq!(missing.status, 400);
    let err: Value = serde_json::from_str(&missing.body).unwrap();
    assert_eq!(err["kind"], "parse");
    assert!(err["hint"].as_str().unwrap().contains("describe"));

    // GET /api/v1/s2?c=ask%20gpu%20vram
    let ask_get = http_request(srv.addr, "GET", &s2_get_url("ask gpu vram"), &[], None).await;
    assert_eq!(ask_get.status, 200);
    let ask_v: Value = serde_json::from_str(&ask_get.body).unwrap();
    assert_eq!(ask_v["cold_inert"], true);
    assert!(!ask_v["matches"].as_array().unwrap().is_empty());

    // POST /api/v1/s2 {"cmd":"ask gpu vram"}
    let ask_post = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"ask gpu vram"}"#),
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

    // GET /api/v1/s2?c=this
    let this_res = http_request(srv.addr, "GET", &s2_get_url("this"), &[], None).await;
    assert_eq!(this_res.status, 200);
    let this_v: Value = serde_json::from_str(&this_res.body).unwrap();
    assert_eq!(this_v["kind"], "host_rollup");
    assert_eq!(this_v["hostname"], "node-zero");
    assert_eq!(this_v["services_up"], 3);

    // GET /api/v1/s2?c=doctor
    let doc_res = http_request(srv.addr, "GET", &s2_get_url("doctor"), &[], None).await;
    assert_eq!(doc_res.status, 200);
    let doc_v: Value = serde_json::from_str(&doc_res.body).unwrap();
    assert_eq!(doc_v["kind"], "doctor");
    assert_eq!(doc_v["health"], "attention");
    assert_eq!(doc_v["coverage"]["state"], "available");
    assert!(doc_v["anomaly_count"].as_u64().unwrap() >= 3);

    // GET /api/v1/s2?c=system.service.inventory%20where%20status=up
    let q_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("system.service.inventory where status=up"),
        &[],
        None,
    )
    .await;
    assert_eq!(q_res.status, 200);
    let q_v: Value = serde_json::from_str(&q_res.body).unwrap();
    assert_eq!(q_v["kind"], "query_result");
    assert_eq!(q_v["domain"], "system.service.inventory");
    assert_eq!(q_v["count"], 3);

    // Projection & sort query: system.service.inventory where status=up orderby id asc take 1 select id,category
    let ind_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url(
            "system.service.inventory where status=up orderby id asc take 1 select id,category",
        ),
        &[],
        None,
    )
    .await;
    assert_eq!(ind_res.status, 200);
    let ind_v: Value = serde_json::from_str(&ind_res.body).unwrap();
    assert_eq!(ind_v["count"], 1);
    assert_eq!(ind_v["rows"][0]["id"], "Dhcp");
    assert_eq!(ind_v["rows"][0].as_object().unwrap().len(), 2);

    // O(1) point lookup: GET /api/v1/s2?c=services%20EventLog
    let pt_res = http_request(srv.addr, "GET", &s2_get_url("service/EventLog"), &[], None).await;
    assert_eq!(pt_res.status, 200);
    let pt_v: Value = serde_json::from_str(&pt_res.body).unwrap();
    assert_eq!(pt_v["kind"], "namespace_read");
    assert_eq!(pt_v["namespace"], "system.service/EventLog");
    assert_eq!(pt_v["value"]["entries"]["id"], "EventLog");

    // Missing point lookup -> 404 JSON
    let nf_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("service/NoSuchService"),
        &[],
        None,
    )
    .await;
    assert_eq!(nf_res.status, 404);
    let nf_v: Value = serde_json::from_str(&nf_res.body).unwrap();
    assert_eq!(nf_v["kind"], "not_found");
}

#[tokio::test]
async fn fleet_member_envelopes_round_trip_over_the_real_router() {
    let srv = spawn_fixture_server().await;
    for cmd in [
        "this",
        "snapshot",
        "describe audio.playback.volume",
        "this then this",
    ] {
        let response = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &[("Content-Type", "application/json")],
            Some(&json!({"cmd":cmd}).to_string()),
        )
        .await;
        assert_eq!(response.status, 200, "{cmd}");
        let decoded = s2_engine::S2Response::from_json(response.body.as_bytes()).unwrap();
        let again = s2_engine::S2Response::from_json(&decoded.json_bytes().unwrap()).unwrap();
        assert_eq!(decoded, again);
    }
    for (payload, expected) in [
        (json!({"cmd":"service/RpcSs plan restart as protobuf"}), 400),
        (
            json!({"cmd":"service/RpcSs plan restart as cbor","as":"json"}),
            200,
        ),
        (json!({"cmd":"service[example@unit.service]"}), 404),
        (
            json!({"resource":"system.service.inventory","point_key":"example@unit.service"}),
            404,
        ),
    ] {
        let response = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &[("Content-Type", "application/json")],
            Some(&payload.to_string()),
        )
        .await;
        assert_eq!(response.status, expected, "{payload}: {}", response.body);
        if expected == 200 {
            s2_engine::S2Response::from_json(response.body.as_bytes()).unwrap();
        }
    }
}

#[tokio::test]
async fn post_exec_supports_shell_linq_wire_query_and_watch_redirect_hint() {
    let srv = spawn_fixture_server().await;

    // 1. Shell-Native LINQ `c`/`cmd` string (clean `this`-free default & explicit `this` compat)
    for cmd in [
        "system.service.inventory where status=up orderby id asc take 1",
        "this system.service.inventory where status=up orderby id asc take 1",
    ] {
        let cmd_body = json!({"cmd": cmd}).to_string();
        let cmd_res = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &[("Content-Type", "application/json")],
            Some(&cmd_body),
        )
        .await;
        assert_eq!(cmd_res.status, 200);
        let cmd_v: Value = serde_json::from_str(&cmd_res.body).unwrap();
        assert_eq!(cmd_v["kind"], "query_result");
        assert_eq!(cmd_v["domain"], "system.service.inventory");
        assert_eq!(cmd_v["count"], 1);
        assert_eq!(cmd_v["rows"][0]["id"], "Dhcp");
    }

    // 2. Direct `linqr_wire::WireQuery` JSON AST
    let wire_body = json!({
        "resource": "system.device.inventory",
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
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&wire_body),
    )
    .await;
    assert_eq!(wire_res.status, 200);
    let wire_v: Value = serde_json::from_str(&wire_res.body).unwrap();
    assert_eq!(wire_v["kind"], "query_result");
    assert_eq!(wire_v["domain"], "system.device.inventory");
    assert_eq!(wire_v["count"], 2);
    assert_eq!(wire_v["rows"][0]["id"], "usb-ssd-1");
    assert_eq!(wire_v["rows"][1]["id"], "net-0");

    let memory_wire_body = json!({
        "version": s2_spec::RESOURCE_QUERY_PROTOCOL_VERSION,
        "resource": "system.compute.memory.inventory",
        "wire_query": { "take": 1, "select": ["id"] }
    })
    .to_string();
    let memory_wire_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&memory_wire_body),
    )
    .await;
    assert_eq!(
        memory_wire_res.status, 200,
        "body: {}",
        memory_wire_res.body
    );
    let memory_wire_v: Value = serde_json::from_str(&memory_wire_res.body).unwrap();
    assert_eq!(memory_wire_v["kind"], "query_result");
    assert_eq!(memory_wire_v["domain"], "system.compute.memory.inventory");
    assert_eq!(memory_wire_v["count"], 1);

    // Showcase relation & exposure queries via POST /api/v1/s2
    let storage_exp_body =
        json!({"cmd": "system.device.inventory having exports where domain=storage"}).to_string();
    let storage_exp_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&storage_exp_body),
    )
    .await;
    assert_eq!(storage_exp_res.status, 200);
    let storage_exp_v: Value = serde_json::from_str(&storage_exp_res.body).unwrap();
    assert_eq!(storage_exp_v["count"], 2);

    let dep_body =
        json!({"cmd": "system.service.inventory having dependencies where target=RpcSs"})
            .to_string();
    let dep_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&dep_body),
    )
    .await;
    assert_eq!(dep_res.status, 200);
    let dep_v: Value = serde_json::from_str(&dep_res.body).unwrap();
    assert_eq!(dep_v["count"], 2);

    let wildcard_body =
        json!({"cmd": "system.service.inventory where status=up and exposure=wildcard"})
            .to_string();
    let wildcard_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&wildcard_body),
    )
    .await;
    assert_eq!(wildcard_res.status, 200);
    let wildcard_v: Value = serde_json::from_str(&wildcard_res.body).unwrap();
    assert_eq!(wildcard_v["count"], 1);
    assert_eq!(wildcard_v["rows"][0]["id"], "RpcSs");

    // 3. Watch command on POST /api/v1/s2 -> 400 pointing cleanly to GET /api/v1/s2?c=watch...
    let watch_body = json!({"cmd": "watch system.service.inventory take 2 within 3s"}).to_string();
    let watch_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&watch_body),
    )
    .await;
    assert_eq!(watch_res.status, 400);
    let watch_v: Value = serde_json::from_str(&watch_res.body).unwrap();
    assert_eq!(watch_v["kind"], "watch_required");
    assert_eq!(
        watch_v["watch_url"],
        s2_get_url("watch system.service.inventory take 2 within 3s")
    );

    for payload in [
        json!({"cmd":"snapshot never-save-on-preview.json","dry_run":true}),
        json!({"cmd":"power.policy do awake --apply","dry_run":true}),
        json!({"cmd":"update plan install scope=security scope=all"}),
        json!({"cmd":"help then watch service.inventory take 1"}),
        json!({"cmd":"watch service.inventory take 1","format":"json"}),
    ] {
        let response = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &[("Content-Type", "application/json")],
            Some(&payload.to_string()),
        )
        .await;
        assert_eq!(response.status, 400, "{payload}: {}", response.body);
        let error: Value = serde_json::from_str(&response.body).unwrap();
        assert!(error["watch_url"].is_null(), "{error}");
    }

    // 4. Dry-run service mutation (including blast radius) & `also` concurrent batch via POST /api/v1/s2
    let dry_body = json!({"cmd": "service/RpcSs plan stop"}).to_string();
    let dry_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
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

    let also_body =
        json!({"cmd": "system.compute.memory.inventory also system.storage.volume.inventory"})
            .to_string();
    let also_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&also_body),
    )
    .await;
    assert_eq!(also_res.status, 200);
    let also_v: Value = serde_json::from_str(&also_res.body).unwrap();
    assert_eq!(also_v["kind"], "batch");
    assert_eq!(also_v["mode"], "concurrent");
    assert_eq!(also_v["results"].as_array().unwrap().len(), 2);

    // 5. Malformed JSON returns structured 400 JSON error (not plain text)
    let bad_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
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
        &s2_get_url("watch system.service.inventory where status=up take 2 within 3s every 100ms"),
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
            let parsed: Value =
                serde_json::from_str(payload.trim()).expect("SSE data line must be valid JSON");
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
    assert_eq!(data_frames[0]["domain"], "system.service.inventory");
    assert_eq!(data_frames[0]["seq"], 1);
    assert_eq!(data_frames[1]["seq"], 2);
    assert_eq!(data_frames[0]["row"]["status"], "up");
    assert_eq!(data_frames[2]["reason"], "complete");

    // `changes_only` suppresses initial snapshot rows
    let changes_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch system.service.inventory changes_only within 80ms every 25ms"),
        &[("Accept", "text/event-stream")],
        None,
    )
    .await;
    assert_eq!(changes_res.status, 200);
    assert!(
        !changes_res.body.contains("event: snapshot"),
        "expected no snapshot events with changes_only, got:\n{}",
        changes_res.body
    );

    // Non-watchable domain (`this`) returns structured 400 JSON error
    let bad_watch = http_request(srv.addr, "GET", &s2_get_url("watch host"), &[], None).await;
    assert_eq!(bad_watch.status, 400);
    let bw_v: Value = serde_json::from_str(&bad_watch.body).unwrap();
    assert_eq!(bw_v["kind"], "query");
}

#[tokio::test]
async fn this_card_returns_valid_machine_card() {
    let srv = spawn_fixture_server().await;

    let res = http_request(srv.addr, "GET", &s2_get_url("card"), &[], None).await;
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

    // GET /api/v1/s2?c=lan returns all 3 fixture peers
    let all_res = http_request(srv.addr, "GET", &s2_get_url("peer.inventory"), &[], None).await;
    assert_eq!(all_res.status, 200);
    let all_v: Value = serde_json::from_str(&all_res.body).unwrap();
    assert_eq!(all_v["kind"], "query_result");
    assert_eq!(all_v["domain"], "system.peer.inventory");
    assert_eq!(all_v["count"], 3);

    // GET /api/v1/s2?c=lan%20cards%20where%20dram_mb%20lt%208192 returns node-small
    let filt_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("peer.inventory where dram_mb lt 8192"),
        &[],
        None,
    )
    .await;
    assert_eq!(filt_res.status, 200);
    let filt_v: Value = serde_json::from_str(&filt_res.body).unwrap();
    assert_eq!(filt_v["kind"], "query_result");
    assert_eq!(filt_v["domain"], "system.peer.inventory");
    assert_eq!(filt_v["count"], 1);
    assert_eq!(filt_v["rows"][0]["id"], "node-small");

    // Count scalar query
    let cnt_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("peer.inventory where dram_mb lt 8192 count"),
        &[],
        None,
    )
    .await;
    assert_eq!(cnt_res.status, 200);
    let cnt_v: Value = serde_json::from_str(&cnt_res.body).unwrap();
    assert_eq!(cnt_v["kind"], "scalar_count");
    assert_eq!(cnt_v["domain"], "system.peer.inventory");
    assert_eq!(cnt_v["count"], 1);

    // POST /api/v1/s2 with capability-pruned VRAM query across fleet
    let fleet_body =
        json!({"cmd": "fleet/all system.compute.memory.inventory where medium=vram"}).to_string();
    let fleet_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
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
    assert!(queried.contains(&"workstation-01"));
    assert!(queried.contains(&"test-01"));
    assert_eq!(skipped, vec!["node-small"]);
    assert_eq!(fleet_v["failures"].as_array().unwrap().len(), 0);
    assert_eq!(fleet_v["results"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn package_suggestions_are_readable_and_plannable_while_locked() {
    let srv = spawn_fleet_server(ServeOptions {
        read_only: true,
        ..ServeOptions::default()
    })
    .await;
    let get = http_request(
        srv.addr,
        "GET",
        "/api/v1/s2?c=package.suggestion.inventory",
        &[],
        None,
    )
    .await;
    assert_eq!(get.status, 200, "{}", get.body);
    let rows: Value = serde_json::from_str(&get.body).unwrap();
    assert_eq!(rows["rows"][0]["id"], "preview-jpeg");
    let cmd = "package.suggestion do install preview-jpeg";
    let plan = http_request(
        srv.addr,
        "GET",
        "/api/v1/s2?c=package.suggestion%20plan%20install%20preview-jpeg",
        &[],
        None,
    )
    .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let receipt: Value = serde_json::from_str(&plan.body).unwrap();
    assert_eq!(
        receipt["current"]["suggestion_ids"],
        json!(["preview-jpeg"])
    );
    assert_eq!(receipt["dry_run"], true);
    let blocked = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&json!({"cmd":cmd}).to_string()),
    )
    .await;
    assert_eq!(blocked.status, 403, "{}", blocked.body);
}

#[tokio::test]
async fn read_only_mode_blocks_mutations_but_allows_dry_run_and_telemetry() {
    let srv = spawn_fleet_server(ServeOptions {
        read_only: true,
        ..ServeOptions::default()
    })
    .await;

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
    let mut_body = json!({"cmd": "service/Spooler do restart"}).to_string();
    let mut_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&mut_body),
    )
    .await;
    assert_eq!(mut_res.status, 403);
    let mut_v: Value = serde_json::from_str(&mut_res.body).unwrap();
    assert_eq!(mut_v["kind"], "read_only");
    assert_eq!(
        mut_v["error"],
        "mutations are disabled in read-only telemetry mode (use plan to preview)"
    );

    // Batched mutation -> 403 Forbidden
    let batch_body = json!({"cmd": "card then service/Spooler do restart"}).to_string();
    let batch_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&batch_body),
    )
    .await;
    assert_eq!(batch_res.status, 403);
    let batch_v: Value = serde_json::from_str(&batch_res.body).unwrap();
    assert_eq!(batch_v["kind"], "read_only");

    // Fleet mutation -> 403 Forbidden
    let lan_mut_body = json!({"cmd": "fleet/test-01 service/Spooler do restart"}).to_string();
    let lan_mut_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&lan_mut_body),
    )
    .await;
    assert_eq!(lan_mut_res.status, 403);
    let lan_mut_v: Value = serde_json::from_str(&lan_mut_res.body).unwrap();
    assert_eq!(lan_mut_v["kind"], "read_only");

    // Dry-run mutation plan -> 200 OK
    let dry_body = json!({"cmd": "service/Spooler plan restart"}).to_string();
    let dry_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&dry_body),
    )
    .await;
    assert_eq!(dry_res.status, 200);
    let dry_v: Value = serde_json::from_str(&dry_res.body).unwrap();
    assert_eq!(dry_v["kind"], "mutation");
    assert_eq!(dry_v["dry_run"], true);

    // Read/card/snapshot/lan commands remain allowed in read-only mode
    for cmd in [
        "card",
        "this card",
        "snapshot",
        "peer.inventory",
        "fleet/all doctor",
    ] {
        let body = json!({"cmd": cmd}).to_string();
        let res = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &[("Content-Type", "application/json")],
            Some(&body),
        )
        .await;
        assert_eq!(
            res.status, 200,
            "expected `{cmd}` to succeed in read-only mode"
        );
    }
}

#[tokio::test]
async fn koi_and_explain_endpoints_return_expected_payloads() {
    let srv = spawn_fleet_server(ServeOptions::default()).await;

    // Root manifest advertises /api/v1/koi and /mcp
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
    assert!(manifest["endpoints"]["GET /api/v1/koi"].is_string());
    assert!(manifest["endpoints"]["POST /mcp"].is_string());

    // GET /api/v1/koi returns valid JSON with a boolean `connected` field
    let koi_res = http_request(srv.addr, "GET", "/api/v1/koi", &[], None).await;
    assert_eq!(koi_res.status, 200);
    let koi_v: Value = serde_json::from_str(&koi_res.body).unwrap();
    assert!(
        koi_v["connected"].is_boolean(),
        "expected boolean `connected` in /api/v1/koi, got: {koi_v}"
    );

    // GET /api/v1/s2?c=explain%20RpcSs returns kind == "explain" with vertical steps
    let exp_res = http_request(srv.addr, "GET", &s2_get_url("explain RpcSs"), &[], None).await;
    assert_eq!(exp_res.status, 200);
    let exp_v: Value = serde_json::from_str(&exp_res.body).unwrap();
    assert_eq!(exp_v["kind"], "explain");
    assert_eq!(exp_v["target"], "RpcSs");
    let steps = exp_v["steps"].as_array().expect("explain steps array");
    assert!(!steps.is_empty(), "expected non-empty explain steps");
    assert!(
        steps.iter().any(|s| s["axis"] == "vertical"),
        "expected at least one vertical step in explain RpcSs, got: {exp_v}"
    );
}

async fn lan_mcp_request(addr: SocketAddr, method: &str, params: Value) -> Value {
    let payload = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    let response = http_request(
        addr,
        "POST",
        "/mcp",
        &[
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.0.2.7"),
        ],
        Some(&payload.to_string()),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let envelope: Value = serde_json::from_str(&response.body).unwrap();
    assert!(envelope.get("error").is_none(), "{envelope}");
    envelope["result"].clone()
}

fn mcp_payload(result: &Value, is_error: bool) -> Value {
    assert_eq!(result["isError"], is_error, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn lan_mcp_discovery_reflects_permitted_domains_and_fields() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    let srv = spawn_server(
        engine.clone(),
        ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        },
    )
    .await;
    for allowed in [false, true] {
        if allowed {
            engine.set_policy(s2_spec::CapabilityPolicy::for_posture(
                s2_spec::PolicyPosture::OpenLanRead,
            ));
        }
        let list = lan_mcp_request(srv.addr, "tools/list", json!({})).await;
        let exec = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "s2_exec")
            .unwrap();
        assert_eq!(exec["annotations"]["readOnlyHint"], true);
        assert_eq!(exec["annotations"]["destructiveHint"], false);
        let domains = exec["_meta"]["s2/resources"].as_array().unwrap();
        assert_eq!(
            domains.contains(&json!("system.process.inventory")),
            allowed
        );
    }
    let result = lan_mcp_request(
        srv.addr,
        "tools/call",
        json!({
            "name":"s2_discover", "arguments":{"mode":"describe","resource":"system.process.inventory"}
        }),
    )
    .await;
    let desc = mcp_payload(&result, false);
    assert_eq!(desc["kind"], "describe_domain");
    let schema = &desc["wire_tool"]["inputSchema"]["x-linqr-entity"];
    assert!(schema["properties"]["id"].is_object());
    assert_eq!(desc["json_schema"], *schema);
    assert!(
        desc["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == "id")
    );
    assert!(!desc.to_string().contains("exe_path"));
}

#[tokio::test]
async fn lan_mcp_structured_exec_veils_paths_and_denies_predicates() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    engine.set_policy(s2_spec::CapabilityPolicy::for_posture(
        s2_spec::PolicyPosture::OpenLanRead,
    ));
    let srv = spawn_server(engine, ServeOptions::default()).await;
    let exec = |query| {
        lan_mcp_request(
            srv.addr,
            "tools/call",
            json!({
                "name":"s2_exec", "arguments":{"resource":"system.process.inventory","wire_query":query}
            }),
        )
    };
    let result = exec(json!({"select":["id","exe_path"]})).await;
    let data = mcp_payload(&result, false);
    let rows = data["rows"].as_array().unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        assert!(row["id"].is_u64(), "{row}");
        assert_eq!(row["exe_path"], "[redacted]");
    }
    let denied = exec(json!({
        "filter":{"field":"exe_path","op":"eq","value":"probe"}
    }))
    .await;
    let error = mcp_payload(&denied, true);
    assert_eq!(error["kind"], "query");
    assert_eq!(error["domain"], "system.process.inventory");
}

#[tokio::test]
async fn streamable_http_mcp_handles_handshake_tools_and_read_only_enforcement() {
    let srv = spawn_fleet_server(ServeOptions {
        read_only: true,
        ..ServeOptions::default()
    })
    .await;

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
            "system.capability.inventory": {},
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
    assert_eq!(
        init_v["result"]["serverInfo"]["name"],
        "s2-semantic-substrate"
    );

    // 2. notifications/initialized -> 202 Accepted
    let notif_res = post_mcp(
        srv.addr,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .await;
    assert_eq!(notif_res.status, 202);

    // 3. ping
    let ping_res = post_mcp(srv.addr, r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#).await;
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
        serde_json::from_str(disc_v["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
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
        serde_json::from_str(exec_v["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(exec_payload["kind"], "explain");
    assert_eq!(exec_payload["target"], "RpcSs");

    // 7. tools/call s2_exec blocks live mutation in --read-only mode with isError: true
    let mut_req = json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "s2_exec",
            "arguments": { "cmd": "service/Spooler do restart" }
        }
    })
    .to_string();
    let mut_res = post_mcp(srv.addr, &mut_req).await;
    assert_eq!(mut_res.status, 200);
    let mut_v: Value = serde_json::from_str(&mut_res.body).unwrap();
    assert_eq!(mut_v["result"]["isError"], true);
    let mut_msg = mut_v["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        mut_msg.contains("plan"),
        "expected plan guidance in read-only MCP error, got: {mut_msg}"
    );

    // 8. tools/call s2_exec permits plan mutation in --read-only mode
    let dry_req = json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {
            "name": "s2_exec",
            "arguments": { "cmd": "service/Spooler plan restart" }
        }
    })
    .to_string();
    let dry_res = post_mcp(srv.addr, &dry_req).await;
    assert_eq!(dry_res.status, 200);
    let dry_v: Value = serde_json::from_str(&dry_res.body).unwrap();
    assert_eq!(dry_v["result"]["isError"], false);
    let dry_payload: Value =
        serde_json::from_str(dry_v["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(dry_payload["kind"], "mutation");
    assert_eq!(dry_payload["dry_run"], true);

    for (cmd, rejected) in [
        (
            "session plan lock then watch service.inventory take 1",
            true,
        ),
        ("session plan lock then get cpu", false),
    ] {
        let req = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
            "name":"s2_exec","arguments":{"cmd":cmd}
        }});
        let resp = post_mcp(srv.addr, &req.to_string()).await;
        let body: Value = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(body["result"]["isError"], rejected, "{body}");
    }
}

#[tokio::test]
async fn capabilities_and_namespace_rest_api_work_with_mime_and_read_only() {
    let srv_rw = spawn_fixture_server().await;
    let srv_ro = spawn_server(
        Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter))),
        ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        },
    )
    .await;

    // 1. GET /api/v1/s2?c=capabilities returns Wave-1 descriptors
    let caps_res = http_request(
        srv_rw.addr,
        "GET",
        &s2_get_url("system.capability.inventory"),
        &[],
        None,
    )
    .await;
    assert_eq!(caps_res.status, 200);
    let caps_v: Value = serde_json::from_str(&caps_res.body).unwrap();
    assert_eq!(caps_v["kind"], "query_result");
    assert_eq!(caps_v["domain"], "system.capability.inventory");
    let cap_names: Vec<&str> = caps_v["rows"]
        .as_array()
        .expect("capabilities rows")
        .iter()
        .filter_map(|r| r["namespace"].as_str())
        .collect();
    for expected in [
        "system.audio.playback.volume",
        "system.appearance.theme",
        "system.clock.sync",
        "system.clipboard.formats",
    ] {
        assert!(
            cap_names.contains(&expected),
            "expected `{expected}` in capabilities, got: {cap_names:?}"
        );
    }

    // Filtered capabilities query via Shell-Native LINQ
    let caps_filt = http_request(
        srv_rw.addr,
        "GET",
        &s2_get_url("system.capability.inventory where access=exec select namespace"),
        &[],
        None,
    )
    .await;
    assert_eq!(caps_filt.status, 200);
    let caps_filt_v: Value = serde_json::from_str(&caps_filt.body).unwrap();
    assert!(caps_filt_v["count"].as_u64().unwrap() >= 2);

    // 2. GET /api/v1/s2?c=get%20audio.volume returns NamespaceRead (moniker expansion)
    let vol_res = http_request(
        srv_rw.addr,
        "GET",
        &s2_get_url("get audio.playback.volume"),
        &[],
        None,
    )
    .await;
    assert_eq!(vol_res.status, 200);
    assert!(vol_res.body.contains("\"kind\":\"namespace_read\""));
    let vol_v: Value = serde_json::from_str(&vol_res.body).unwrap();
    assert_eq!(vol_v["namespace"], "system.audio.playback.volume");
    assert_eq!(vol_v["value"]["type"], "float");
    assert_eq!(vol_v["value"]["value"], 0.72);

    // 3. GET /api/v1/s2?c=get%20audio.devices.playback%20select%20id,name returns filtered QueryResult
    let devs_res = http_request(
        srv_rw.addr,
        "GET",
        &s2_get_url("get audio.playback.inventory select id,name"),
        &[],
        None,
    )
    .await;
    assert_eq!(devs_res.status, 200);
    let devs_v: Value = serde_json::from_str(&devs_res.body).unwrap();
    assert_eq!(devs_v["kind"], "query_result");
    assert_eq!(devs_v["domain"], "system.audio.playback.inventory");
    let rows = devs_v["rows"].as_array().expect("playback rows");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].as_object().unwrap().len(), 2);
    assert!(rows[0]["id"].is_string());
    assert!(rows[0]["name"].is_string());

    // 4. GET /api/v1/s2?c=get%20clipboard with Accept: text/plain returns raw bytes with Content-Type: text/plain...
    let clip_raw = http_request(
        srv_rw.addr,
        "GET",
        &s2_get_url("get clipboard.content"),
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

    // GET /api/v1/s2?c=get%20clipboard with Accept: image/png returns raw PNG magic bytes
    let clip_png = http_request(
        srv_rw.addr,
        "GET",
        &s2_get_url("get clipboard.content"),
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

    // GET /api/v1/s2?c=get%20clipboard with Accept: */* returns JSON NamespaceRead
    let clip_json = http_request(
        srv_rw.addr,
        "GET",
        &s2_get_url("get clipboard.content"),
        &[("Accept", "*/*")],
        None,
    )
    .await;
    assert_eq!(clip_json.status, 200);
    assert!(clip_json.body.contains("\"kind\":\"namespace_read\""));
    let clip_json_v: Value = serde_json::from_str(&clip_json.body).unwrap();
    assert_eq!(clip_json_v["namespace"], "system.clipboard.content");
    assert_eq!(clip_json_v["value"]["type"], "blob");

    // 5. POST /api/v1/s2 set clipboard.content plan succeeds in --read-only mode
    let set_dry = http_request(
        srv_ro.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"set clipboard.content \"hello\"","dry_run":true}"#),
    )
    .await;
    assert_eq!(set_dry.status, 200, "body: {}", set_dry.body);
    let set_dry_v: Value = serde_json::from_str(&set_dry.body).unwrap();
    assert_eq!(set_dry_v["kind"], "namespace_receipt");
    assert_eq!(set_dry_v["namespace"], "system.clipboard.content");
    assert_eq!(set_dry_v["dry_run"], true);
    assert_eq!(set_dry_v["outcome"], "planned_dry_run");

    // Live set without dry_run in --read-only mode returns 403
    let set_live_ro = http_request(
        srv_ro.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"set clipboard.content \"hello\""}"#),
    )
    .await;
    assert_eq!(set_live_ro.status, 403);
    let set_ro_v: Value = serde_json::from_str(&set_live_ro.body).unwrap();
    assert_eq!(set_ro_v["kind"], "read_only");

    // Live set in rw mode works (incl. slash-keyed item)
    let put_vol = http_request(
        srv_rw.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"set playback/stereo-mix.volume 0.42"}"#),
    )
    .await;
    assert_eq!(put_vol.status, 200, "body: {}", put_vol.body);
    let put_vol_v: Value = serde_json::from_str(&put_vol.body).unwrap();
    assert_eq!(put_vol_v["kind"], "namespace_receipt");
    assert_eq!(put_vol_v["outcome"], "applied");
    assert_eq!(put_vol_v["current"], 0.42);

    // 6. POST /api/v1/s2 clock do sync with dry_run: true returns planned_dry_run receipt
    let sync_dry = http_request(
        srv_ro.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"clock do sync ntp.service.org","dry_run":true}"#),
    )
    .await;
    assert_eq!(sync_dry.status, 200, "body: {}", sync_dry.body);
    let sync_v: Value = serde_json::from_str(&sync_dry.body).unwrap();
    assert_eq!(sync_v["kind"], "namespace_receipt");
    assert_eq!(sync_v["namespace"], "system.clock.sync");
    assert_eq!(sync_v["verb"], "run");
    assert_eq!(sync_v["dry_run"], true);
    assert_eq!(sync_v["outcome"], "planned_dry_run");

    // Live run without dry_run in --read-only mode returns 403
    let sync_live_ro = http_request(
        srv_ro.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"clock do sync ntp.service.org"}"#),
    )
    .await;
    assert_eq!(sync_live_ro.status, 403);
    let sync_ro_v: Value = serde_json::from_str(&sync_live_ro.body).unwrap();
    assert_eq!(sync_ro_v["kind"], "read_only");
}

#[tokio::test]
async fn raw_proxy_and_local_listener_keep_separate_authority() {
    let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_addr = direct.local_addr().unwrap();
    let raw_addr = proxy.local_addr().unwrap();
    let handle = tokio::spawn(serve_listeners(
        Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter))),
        direct,
        Some(proxy),
        ServeOptions::default(),
    ));
    for (addr, expected) in [(local_addr, "local"), (raw_addr, "lan")] {
        let res = http_request(addr, "GET", "/api/v1/policy", &[], None).await;
        assert_eq!(
            serde_json::from_str::<Value>(&res.body).unwrap()["caller_ring"],
            expected
        );
    }
    let denied = http_request(raw_addr, "GET", "/api/v1/s2?c=display.preview", &[], None).await;
    assert_eq!(denied.status, 403);
    handle.abort();
}

#[test]
fn tcp_never_derives_membership_from_request_headers() {
    let mut headers = HeaderMap::new();
    let local = Some("127.0.0.1".parse().unwrap());
    headers.insert(header::HOST, "localhost:7722".parse().unwrap());
    assert_eq!(classify_caller_ring(local, &headers), TrustRing::Local);
    assert_eq!(classify_caller_ring(None, &headers), TrustRing::Lan);
    assert_eq!(
        classify_caller_ring(Some("192.0.2.1".parse().unwrap()), &headers),
        TrustRing::Lan
    );
    headers.insert(header::HOST, "s2.node.test.internal".parse().unwrap());
    assert_eq!(classify_caller_ring(local, &headers), TrustRing::Lan);
    headers.insert("x-forwarded-for", "192.0.2.10".parse().unwrap());
    headers.insert("x-forwarded-proto", "https".parse().unwrap());
    headers.insert("x-koi-caller", "local".parse().unwrap());
    assert_eq!(classify_caller_ring(local, &headers), TrustRing::Lan);
    headers.insert(header::HOST, "localhost".parse().unwrap());
    assert_eq!(classify_caller_ring(local, &headers), TrustRing::Lan);
}

#[tokio::test]
async fn host_origin_core_telemetry_policy_and_policy_path_hardening_work() {
    let srv = spawn_fixture_server().await;

    // 1. DNS rebinding: untrusted external Host header rejected with 403
    let evil_host = http_request(
        srv.addr,
        "GET",
        "/api/v1/policy",
        &[("Host", "evil.example:7722")],
        None,
    )
    .await;
    assert_eq!(evil_host.status, 403, "body: {}", evil_host.body);
    assert!(evil_host.body.contains("host_rejected"));

    // 2. CSRF: cross-origin Origin header rejected with 403 on PUT /api/v1/policy and POST /api/v1/s2
    let evil_origin_put = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
        &[
            ("Content-Type", "application/json"),
            ("Origin", "https://evil.example"),
        ],
        Some(r#"{"locked":false}"#),
    )
    .await;
    assert_eq!(
        evil_origin_put.status, 403,
        "body: {}",
        evil_origin_put.body
    );
    assert!(evil_origin_put.body.contains("origin_rejected"));

    let evil_origin_post = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json"), ("Origin", "null")],
        Some(r#"{"cmd":"this"}"#),
    )
    .await;
    assert_eq!(
        evil_origin_post.status, 403,
        "body: {}",
        evil_origin_post.body
    );
    assert!(evil_origin_post.body.contains("origin_rejected"));

    // 3. GET /api/v1/policy hides policy_path from non-local callers
    let lan_policy = http_request(
        srv.addr,
        "GET",
        "/api/v1/policy",
        &[("X-Forwarded-For", "192.168.1.250")],
        None,
    )
    .await;
    assert_eq!(lan_policy.status, 200, "body: {}", lan_policy.body);
    let lan_pol_v: Value = serde_json::from_str(&lan_policy.body).unwrap();
    assert_eq!(lan_pol_v["caller_ring"], "lan");
    assert!(lan_pol_v.get("policy_path").is_none());

    // 4. Core telemetry read domains obey CapabilityPolicy (Lan denied under default TrustedMesh)
    let lan_procs = http_request(
        srv.addr,
        "GET",
        &s2_get_url("system.process.inventory take 2"),
        &[("X-Forwarded-For", "192.168.1.250")],
        None,
    )
    .await;
    assert_eq!(lan_procs.status, 403, "body: {}", lan_procs.body);
    assert!(lan_procs.body.contains("policy_denied"));

    let lan_wire = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.168.1.250"),
        ],
        Some(r#"{"version":2,"resource":"system.process.inventory","wire_query":{}}"#),
    )
    .await;
    assert_eq!(lan_wire.status, 403, "body: {}", lan_wire.body);
    assert!(lan_wire.body.contains("policy_denied"));
}

fn parse_sse_frames(body: &str) -> Vec<(String, Value)> {
    let mut frames = Vec::new();
    let mut current_event = String::new();
    for line in body.lines() {
        if let Some(ev) = line.strip_prefix("event:") {
            current_event = ev.trim().to_owned();
        } else if let Some(payload) = line.strip_prefix("data:") {
            let parsed: Value =
                serde_json::from_str(payload.trim()).expect("SSE data line must be valid JSON");
            frames.push((current_event.clone(), parsed));
        }
    }
    frames
}

#[tokio::test]
async fn policy_api_and_trust_ring_enforcement_work() {
    let srv = spawn_fixture_server().await;
    let lan_headers = [("X-Forwarded-For", "192.168.1.250")];

    // 0. Discovery manifest advertises /api/v1/policy + /api/v1/s2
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
    assert!(manifest["endpoints"]["GET /api/v1/policy"].is_string());
    assert!(manifest["endpoints"]["PUT /api/v1/policy"].is_string());
    assert!(manifest["endpoints"]["GET /api/v1/s2?c=<cmd>"].is_string());

    // 1. GET /api/v1/policy returns default `trusted_mesh` posture & built-in privacy overrides
    let pol_res = http_request(srv.addr, "GET", "/api/v1/policy", &[], None).await;
    assert_eq!(pol_res.status, 200);
    let pol_v: Value = serde_json::from_str(&pol_res.body).unwrap();
    assert_eq!(pol_v["policy"]["posture"], "trusted_mesh");
    assert_eq!(pol_v["effective_ceilings"]["system.audio"]["read"], "local");
    assert_eq!(pol_v["runtime_only"], true);
    assert!(pol_v.get("policy_path").is_none());
    assert!(pol_v["warning"].is_string());
    assert_eq!(pol_v["read_only_clamp"], false);
    assert_eq!(pol_v["caller_ring"], "local");
    assert_eq!(
        pol_v["policy"]["overrides"]["system.audio.playback.spectrum"]["stream"],
        "mesh"
    );
    assert_eq!(
        pol_v["policy"]["overrides"]["system.audio.recording.inventory"]["stream"],
        "local"
    );
    assert_eq!(
        pol_v["policy"]["overrides"]["system.clipboard"]["read"],
        "local"
    );

    // 2. Simulated Lan caller is denied (403 policy_denied) on clipboard, recording tap,
    //    audio.playback.spectrum, POST /api/v1/s2 get clipboard, POST /mcp get clipboard, and PUT /api/v1/policy
    let lan_clip = http_request(
        srv.addr,
        "GET",
        &s2_get_url("get clipboard"),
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
        &s2_get_url("watch recording/mic-1.spectrum take 1 within 1s"),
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
        &s2_get_url("watch audio.playback.spectrum bins=8 layout=mono every 20ms take 2"),
        &lan_headers,
        None,
    )
    .await;
    assert_eq!(
        lan_spec_denied.status, 403,
        "body: {}",
        lan_spec_denied.body
    );
    let lan_spec_v: Value = serde_json::from_str(&lan_spec_denied.body).unwrap();
    assert_eq!(lan_spec_v["kind"], "policy_denied");
    assert_eq!(lan_spec_v["namespace"], "system.audio.playback.spectrum");
    assert_eq!(lan_spec_v["verb"], "stream");
    assert_eq!(lan_spec_v["required_ring"], "mesh");
    assert_eq!(lan_spec_v["caller_ring"], "lan");

    let lan_exec_denied = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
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
        "/api/v1/policy",
        &[
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.168.1.250"),
        ],
        Some(r#"{"namespace":"system.audio.playback.spectrum","stream":"lan"}"#),
    )
    .await;
    assert_eq!(lan_put_policy.status, 403, "body: {}", lan_put_policy.body);
    let lan_put_v: Value = serde_json::from_str(&lan_put_policy.body).unwrap();
    assert_eq!(lan_put_v["kind"], "policy_denied");
    assert_eq!(lan_put_v["required_ring"], "local");
    assert_eq!(lan_put_v["caller_ring"], "lan");

    // 3. Local caller updates `system.audio.playback.spectrum` `stream: "lan"` -> Lan caller is now allowed!
    let local_put = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
        &[("Content-Type", "application/json")],
        Some(r#"{"namespace":"system.audio.playback.spectrum","stream":"lan"}"#),
    )
    .await;
    assert_eq!(local_put.status, 200, "body: {}", local_put.body);
    let local_put_v: Value = serde_json::from_str(&local_put.body).unwrap();
    assert_eq!(
        local_put_v["policy"]["overrides"]["system.audio.playback.spectrum"]["stream"],
        "lan"
    );

    let lan_spec_ok = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch audio.playback.spectrum bins=8 layout=mono every 20ms take 2 within 3s"),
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
        assert_eq!(frame["domain"], "system.audio.playback.spectrum");
        assert_eq!(frame["row"]["bins"], 8);
        assert_eq!(frame["row"]["layout"], "mono");
        assert_eq!(frame["row"]["bands"].as_array().unwrap().len(), 8);
    }

    // 4. Stereo spectrum stream with bins=3 emits left & right channel arrays of len 3
    let stereo_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url(
            "watch audio.playback.spectrum bins=3 layout=stereo every 20ms take 2 within 3s",
        ),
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
        Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter))),
        ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        },
    )
    .await;
    let ro_put_pol = http_request(
        srv_ro.addr,
        "PUT",
        "/api/v1/policy",
        &[("Content-Type", "application/json")],
        Some(r#"{"posture":"open_lan_read"}"#),
    )
    .await;
    assert_eq!(ro_put_pol.status, 200, "body: {}", ro_put_pol.body);
    let ro_pol_v: Value = serde_json::from_str(&ro_put_pol.body).unwrap();
    assert_eq!(ro_pol_v["policy"]["posture"], "open_lan_read");
    assert_eq!(ro_pol_v["read_only_clamp"], true);
    assert_eq!(
        ro_pol_v["effective_ceilings"]["system.power.reboot"]["run"],
        "off"
    );

    let ro_write_clamped = http_request(
        srv_ro.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"set audio.playback.volume 0.5"}"#),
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
    assert_eq!(&bytes[..8], &PNG_SIG, "expected valid 8-byte PNG signature");
    assert_eq!(&bytes[12..16], b"IHDR", "expected IHDR chunk at offset 12");
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let color_type = bytes[25];
    (width, height, color_type)
}

#[tokio::test]
async fn display_http_images_json_and_per_monitor_endpoints_work() {
    let srv = spawn_fixture_server().await;

    // 1. GET /api/v1/s2?c=display.inventory returns 200 with fixture monitors
    let mons_res = http_request(srv.addr, "GET", &s2_get_url("display.inventory"), &[], None).await;
    assert_eq!(mons_res.status, 200, "body: {}", mons_res.body);
    let mons_v: Value = serde_json::from_str(&mons_res.body).unwrap();
    assert_eq!(mons_v["kind"], "query_result");
    assert_eq!(mons_v["domain"], "system.display.inventory");
    let mon_rows = mons_v["rows"].as_array().expect("monitors rows");
    assert_eq!(mon_rows.len(), 2);
    assert_eq!(mon_rows[0]["id"], "mon-1");
    assert_eq!(mon_rows[0]["primary"], true);
    assert_eq!(mon_rows[1]["id"], "mon-2");
    assert_eq!(mon_rows[1]["primary"], false);

    // 2. GET /api/v1/s2?c=display.preview with Accept: image/png returns valid 320px RGB PNG + no-store
    let prev_png = http_request(
        srv.addr,
        "GET",
        &s2_get_url("display.preview"),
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
        &s2_get_url("display.preview"),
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
        &s2_get_url_with("display.preview", "format=raw"),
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
        &s2_get_url("display.preview"),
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

    // 3. GET /api/v1/s2?c=display.capture%20width=256%20mode=gray with Accept: image/png -> grayscale PNG
    let gray_png = http_request(
        srv.addr,
        "GET",
        &s2_get_url("display.capture width=256 mode=gray"),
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

    // 4a. Clean per-monitor slash addressing: display/mon-2.capture width=192
    let screen_mon2 = http_request(
        srv.addr,
        "GET",
        &s2_get_url("display/mon-2.capture width=192"),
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

    // 4b. Per-monitor preview: display/mon-2.preview with Accept: image/png
    let mon2_png = http_request(
        srv.addr,
        "GET",
        &s2_get_url("display/mon-2.preview"),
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
    for bad_cmd in [
        "display.capture width=16",
        "display.capture width=9999",
        "display.capture width=abc",
        "display.capture mode=cmyk",
        "watch display.capture width=10 take 1",
        "watch display.capture mode=hsv take 1",
    ] {
        let res = http_request(srv.addr, "GET", &s2_get_url(bad_cmd), &[], None).await;
        assert_eq!(
            res.status, 400,
            "expected 400 for `{bad_cmd}`, got {} body: {}",
            res.status, res.body
        );
        let err_v: Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(err_v["kind"], "parse", "cmd: {bad_cmd}, body: {err_v}");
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
        &s2_get_url("display.preview"),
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
        &s2_get_url("watch display.capture take 1 every 20ms within 3s"),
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

    // 2. Local SSE stream: watch display.capture width=160 mode=gray every 20ms take 2 within 3s
    let sse_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display.capture width=160 mode=gray every 20ms take 2 within 3s"),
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

    // 3. Per-monitor SSE via `display/mon-2.capture`, `display/mon-2.capture`, and `select ...`
    let screen_mon2_sse = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display/mon-2.capture width=128 every 20ms take 1 within 3s"),
        &[("Accept", "text/event-stream")],
        None,
    )
    .await;
    assert_eq!(
        screen_mon2_sse.status, 200,
        "body: {}",
        screen_mon2_sse.body
    );
    let screen_mon2_frames = parse_sse_frames(&screen_mon2_sse.body);
    assert_eq!(screen_mon2_frames.len(), 2);
    assert_eq!(screen_mon2_frames[0].1["row"]["monitor_id"], "mon-2");
    assert_eq!(screen_mon2_frames[0].1["row"]["width"], 128);

    let mon2_sse = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display/mon-2.capture width=128 every 20ms take 1 within 3s"),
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
        &s2_get_url(
            "watch display/mon-2.capture every 20ms take 1 within 3s select luma,dominant_color,motion",
        ),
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

    // 4. Local operator widens policy via PUT /api/v1/policy -> Lan caller now gets 200 OK on both!
    let widen_preview = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
        &[("Content-Type", "application/json")],
        Some(r#"{"namespace":"system.display.preview","read":"lan"}"#),
    )
    .await;
    assert_eq!(widen_preview.status, 200, "body: {}", widen_preview.body);

    let widen_stream = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
        &[("Content-Type", "application/json")],
        Some(r#"{"namespace":"system.display.capture","stream":"lan"}"#),
    )
    .await;
    assert_eq!(widen_stream.status, 200, "body: {}", widen_stream.body);

    let lan_prev_ok = http_request(
        srv.addr,
        "GET",
        &s2_get_url("display.preview"),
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
        &s2_get_url("watch display.capture take 1 every 20ms within 3s"),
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

fn parse_multipart_parts(body: &[u8], boundary: &str) -> Vec<(BTreeMap<String, String>, Vec<u8>)> {
    let delim = format!("--{boundary}\r\n");
    let delim_bytes = delim.as_bytes();
    let mut parts = Vec::new();
    let mut pos = 0usize;

    while let Some(rel) = body[pos..]
        .windows(delim_bytes.len())
        .position(|w| w == delim_bytes)
    {
        let head_start = pos + rel + delim_bytes.len();
        let Some(head_rel) = body[head_start..].windows(4).position(|w| w == b"\r\n\r\n") else {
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

    // 0. Root manifest advertises /api/v1/codec & /api/v1/proto/{resource}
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
    assert!(manifest["endpoints"]["GET /api/v1/codec"].is_string());
    assert!(manifest["endpoints"]["GET /api/v1/proto/{resource}"].is_string());

    // 1. GET /api/v1/codec -> descriptor (entities, clauses), stats, display_encoders
    let codec_res = http_request(srv.addr, "GET", "/api/v1/codec", &[], None).await;
    assert_eq!(codec_res.status, 200, "body: {}", codec_res.body);
    let codec_v: Value = serde_json::from_str(&codec_res.body).unwrap();
    let entities = codec_v["descriptor"]["entities"]
        .as_array()
        .expect("descriptor.entities array");
    assert!(
        entities
            .iter()
            .any(|e| e["name"] == "system.process.inventory")
    );
    assert!(
        entities
            .iter()
            .any(|e| e["name"] == "system.service.inventory")
    );
    assert!(
        entities
            .iter()
            .any(|e| e["name"] == "system.display.capture")
    );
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

    // 2. GET /api/v1/proto/system.process.inventory -> 200 OK text/x-protobuf; charset=utf-8
    let proto_res = http_request(
        srv.addr,
        "GET",
        "/api/v1/proto/system.process.inventory",
        &[],
        None,
    )
    .await;
    assert_eq!(proto_res.status, 200, "body: {}", proto_res.body);
    assert_eq!(
        proto_res.headers.get("content-type").map(String::as_str),
        Some("text/x-protobuf; charset=utf-8")
    );
    assert!(proto_res.body.contains("syntax = \"proto3\";"));
    assert!(proto_res.body.contains("package s2.v1;"));
    assert!(proto_res.body.contains("message ProcessRecord {"));
    assert!(proto_res.body.contains("message ProcessRecordBatch {"));

    // 3. GET /api/v1/proto/nonexistent -> 404 JSON listing registered entities
    let missing = http_request(srv.addr, "GET", "/api/v1/proto/nonexistent", &[], None).await;
    assert_eq!(missing.status, 404, "body: {}", missing.body);
    let err_v: Value = serde_json::from_str(&missing.body).unwrap();
    assert_eq!(err_v["kind"], "unknown_entity");
    let avail = err_v["available_entities"]
        .as_array()
        .expect("available_entities list");
    assert!(avail.iter().any(|e| e == "system.process.inventory"));
    assert!(avail.iter().any(|e| e == "system.service.inventory"));
}

#[tokio::test]
async fn domain_binary_wire_outputs_cbor_and_protobuf_work() {
    let srv = spawn_fixture_server().await;

    // 1. GET /api/v1/s2?c=system.process.inventory%20take%203&as=cbor -> valid RFC 8949 CBOR array of 3 rows
    let cbor_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url_with("system.process.inventory take 3", "as=cbor"),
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
        &s2_get_url("system.service.inventory take 3 as cbor"),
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

    // 2. GET /api/v1/s2?c=system.process.inventory%20take%203%20as%20protobuf -> valid Protobuf v3 ProcessRecordBatch
    let pb_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("system.process.inventory take 3 as protobuf"),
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
    let mut cursor = 0usize;
    let mut pb_count = 0usize;
    while cursor < pb_res.body_bytes.len() {
        assert_eq!(
            pb_res.body_bytes[cursor], 0x0A,
            "expected repeated field 1 tag"
        );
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
        &s2_get_url("system.service.inventory take 3 as protobuf"),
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
        &s2_get_url("system.process.inventory take 2"),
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

    // 4. POST /api/v1/s2 with `c: "system.process.inventory take 2 as protobuf"`
    let exec_pb = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"system.process.inventory take 2 as protobuf"}"#),
    )
    .await;
    assert_eq!(exec_pb.status, 200);
    assert_eq!(
        exec_pb.headers.get("content-type").map(String::as_str),
        Some("application/x-protobuf")
    );
    assert_eq!(exec_pb.body_bytes, accept_pb.body_bytes);

    // 5. GET /api/v1/s2?c=processes&as=proto -> .proto3 schema
    let proto_q = http_request(
        srv.addr,
        "GET",
        &s2_get_url_with("system.process.inventory", "as=proto"),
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
        &s2_get_url("display.capture width=128 compression=none as png"),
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
        &s2_get_url("display.capture width=128 compression=auto"),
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
        &s2_get_url("display.capture compression=webp"),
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
        &s2_get_url_with(
            "watch display.capture width=160 compression=auto every 20ms take 2",
            "wire=multipart",
        ),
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

    // 2. Local caller streams 2 zero-Base64 multipart/x-mixed-replace frames via `?wire=multipart`
    let mp_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url_with(
            "watch display.capture width=160 compression=auto every 20ms take 2 within 3s",
            "wire=multipart",
        ),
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
        &s2_get_url("watch system.metric.inventory every 20ms take 2 within 3s as cbor-seq"),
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
        let (val, consumed) =
            cbor::decode_cbor_value(&cbor_res.body_bytes[cursor..]).expect("valid CBOR-Seq item");
        assert!(consumed > 0);
        cursor += consumed;
        cbor_items.push(val);
    }
    assert_eq!(cbor_items.len(), 2);
    for item in &cbor_items {
        assert_eq!(item["domain"], "system.metric.inventory");
        assert!(item["row"]["id"].is_string());
    }

    // 2. Delimited Protobuf v3 watch stream over metrics
    let pb_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch system.metric.inventory every 20ms take 2 within 3s as protobuf"),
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
        &s2_get_url("watch display.capture width=96 every 20ms take 1 within 3s as cbor-seq"),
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

    // 1. GET /api/v1/proto/events -> 200, text/x-protobuf, message SystemEventRecord
    let proto_res = http_request(srv.addr, "GET", "/api/v1/proto/events", &[], None).await;
    assert_eq!(proto_res.status, 200, "body: {}", proto_res.body);
    assert_eq!(
        proto_res.headers.get("content-type").map(String::as_str),
        Some("text/x-protobuf; charset=utf-8")
    );
    assert!(proto_res.body.contains("syntax = \"proto3\";"));
    assert!(proto_res.body.contains("package s2.v1;"));
    assert!(proto_res.body.contains("message SystemEventRecord {"));

    // 2. GET /api/v1/s2?c=watch%20system.events%20take%201%20within%201s -> SSE snapshot + done
    let sse_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch system.events take 1 within 1s"),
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

    // 3. Alias `events` with `as cbor-seq` and `as protobuf` (plus `Accept` negotiation)
    let cbor_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch events take 1 within 1s as cbor-seq"),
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
        &s2_get_url("watch events take 1 within 1s as protobuf"),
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

    // Accept header binary negotiation on `event` alias
    let accept_cbor = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch events take 1 within 1s"),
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
        &s2_get_url("watch system.events take 1 within 1s"),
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
async fn capability_transitions_stream_encodings_and_policy() {
    let srv = spawn_fixture_server().await;
    let proto = http_request(
        srv.addr,
        "GET",
        "/api/v1/proto/capability.transitions",
        &[],
        None,
    )
    .await;
    assert!(
        proto.body.contains("message CapabilityTransition"),
        "{}",
        proto.body
    );
    for format in ["sse", "ndjson", "cbor-seq", "protobuf"] {
        let url = s2_get_url(&format!(
            "watch capability.transitions take 1 within 5s as {format}"
        ));
        let res = http_request(srv.addr, "GET", &url, &[], None).await;
        assert_eq!(res.status, 200, "{}", res.body);
        match format {
            "sse" => {
                let frames = parse_sse_frames(&res.body);
                assert_eq!(frames.len(), 2);
                assert_eq!(frames[0].1["row"]["event"], "ready");
                assert_eq!(frames[1].0, "done");
            }
            "cbor-seq" => assert_eq!(
                cbor::decode_cbor_value(&res.body_bytes).unwrap().0["row"]["event"],
                "ready"
            ),
            "ndjson" => assert_eq!(
                serde_json::from_str::<Value>(res.body.lines().next().unwrap()).unwrap()["row"]["event"],
                "ready"
            ),
            _ => assert!(protobuf::decode_varint(&res.body_bytes).unwrap().0 > 0),
        }
        let denied = http_request(
            srv.addr,
            "GET",
            &url,
            &[("X-Forwarded-For", "192.0.2.1")],
            None,
        )
        .await;
        assert_eq!(denied.status, 403);
    }
}

#[tokio::test]
async fn tier0_namespace_watches_and_clipboard_policy_work() {
    let srv = spawn_fixture_server().await;

    // 1. watch audio.inventory -> 200 SSE with fixture audio device snapshot
    let audio_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch audio.inventory take 1 within 1s"),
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
    assert_eq!(audio_frames[0].1["domain"], "system.audio.inventory");
    assert!(audio_frames[0].1["row"]["id"].is_string());
    assert!(audio_frames[0].1["row"]["name"].is_string());

    // Inventory watches also work (including protobuf binary framing)
    let audio_pb = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch audio.inventory take 1 within 1s as protobuf"),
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

    // 2. watch display.inventory -> 200 SSE with fixture monitor snapshot
    let mon_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display.inventory take 1 within 1s"),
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
        "unexpected display.inventory SSE sequence, body:\n{}",
        mon_res.body
    );
    assert_eq!(mon_frames[0].1["domain"], "system.display.inventory");
    assert_eq!(mon_frames[0].1["row"]["id"], "mon-1");
    assert!(mon_frames[0].1["row"]["width"].as_u64().unwrap() > 0);

    // 3. watch appearance -> 200 SSE with appearance snapshot
    let app_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch appearance take 1 within 1s"),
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

    // 4. watch clipboard -> 403 Forbidden (policy_denied) under default policy
    let clip_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch clipboard take 1"),
        &[],
        None,
    )
    .await;
    assert_eq!(clip_res.status, 403, "body: {}", clip_res.body);
    let clip_v: Value = serde_json::from_str(&clip_res.body).unwrap();
    assert_eq!(clip_v["kind"], "policy_denied");
    assert_eq!(clip_v["namespace"], "system.clipboard");
    assert_eq!(clip_v["verb"], "stream");
    assert_eq!(clip_v["required_ring"], "off");

    // `system.clipboard.formats` also enforces stream=Off under default policy
    let clip_mime_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch system.clipboard.formats take 1"),
        &[],
        None,
    )
    .await;
    assert_eq!(clip_mime_res.status, 403, "body: {}", clip_mime_res.body);
    let cm_v: Value = serde_json::from_str(&clip_mime_res.body).unwrap();
    assert_eq!(cm_v["kind"], "policy_denied");
    assert_eq!(cm_v["namespace"], "system.clipboard.formats");
    assert_eq!(cm_v["verb"], "stream");
}

#[tokio::test]
async fn codec_describe_includes_media_codecs_and_active_taps() {
    let srv = spawn_fixture_server().await;

    // GET /api/v1/codec includes `media_codecs` and `active_taps` alongside existing fields
    let res = http_request(srv.addr, "GET", "/api/v1/codec", &[], None).await;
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

    // 1. Local caller streaming `watch playback.samples take 2 within 1s as wav` gets valid RIFF/WAV + PCM bytes
    let wav_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch playback.samples take 2 within 1s as wav"),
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

    // An output preference must never turn inventory access into sample capture.
    let inventory = http_request(
        srv.addr,
        "GET",
        &s2_get_url_with("watch playback.inventory take 1 within 1s", "as=wav"),
        &[],
        None,
    )
    .await;
    assert_eq!(inventory.status, 400);

    // 2. Both the output parameter and command format stream valid WAV.
    for url in [
        s2_get_url_with("watch playback.samples take 1 within 1s", "as=wav"),
        s2_get_url("watch playback.samples take 1 within 1s as wav"),
    ] {
        let res = http_request(srv.addr, "GET", &url, &[], None).await;
        assert_eq!(res.status, 200, "{url} body: {}", res.body);
        assert_eq!(
            res.headers.get("content-type").map(String::as_str),
            Some("audio/wav")
        );
        assert!(res.body_bytes.len() > 44, "{url} missing PCM payload");
        assert_eq!(&res.body_bytes[0..4], b"RIFF");
        assert_eq!(&res.body_bytes[8..16], b"WAVEfmt ");
        assert_eq!(&res.body_bytes[36..40], b"data");
    }

    // 3. Simulated remote `Lan` caller requesting `watch recording.samples as wav` is strictly denied (403)
    let mic_denied = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch recording.samples as wav"),
        &[("X-Forwarded-For", "192.168.1.250")],
        None,
    )
    .await;
    assert_eq!(mic_denied.status, 403, "body: {}", mic_denied.body);
    let den_v: Value = serde_json::from_str(&mic_denied.body).unwrap();
    assert_eq!(den_v["kind"], "policy_denied");
    assert_eq!(den_v["namespace"], "system.audio.recording.samples");
    assert_eq!(den_v["verb"], "stream");
    assert_eq!(den_v["caller_ring"], "lan");

    let rec_denied = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch recording.samples as wav"),
        &[("X-Forwarded-For", "192.168.1.250")],
        None,
    )
    .await;
    assert_eq!(rec_denied.status, 403, "body: {}", rec_denied.body);
    let rec_v: Value = serde_json::from_str(&rec_denied.body).unwrap();
    assert_eq!(rec_v["kind"], "policy_denied");
    assert_eq!(rec_v["namespace"], "system.audio.recording.samples");
}

#[tokio::test]
async fn watch_pipeline_file_source_strictly_blocks_remote_callers() {
    let srv = spawn_fixture_server().await;

    // 1. Simulated `Lan` caller is strictly blocked on `system.file.read` BEFORE touching disk
    let lan_denied = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch 'file://./pic.ppm' as mjpeg"),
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
    let tmp_path = crate::test_support::unique_path("web-pipeline-file.ppm");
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
    let req_path = s2_get_url(&format!("watch \"{file_uri}\" take 1 within 2s as mjpeg"));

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
    assert_eq!(
        hdrs.get("content-type").map(String::as_str),
        Some("image/png")
    );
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
        &s2_get_url("watch display.capture width=640 every 30hz as mp4"),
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
    for url in [
        s2_get_url("watch display.capture width=640 every 30hz as mp4"),
        s2_get_url_with("watch display.capture width=640 every 30hz", "as=mp4"),
        s2_get_url("watch display/mon-1.capture width=640 + playback.samples as mp4"),
        s2_get_url("watch display.capture width=640 every 30hz + playback.samples as mp4"),
    ] {
        let res = http_request(srv.addr, "GET", &url, &[], None).await;
        assert_eq!(res.status, 501, "{url} body: {}", res.body);
        let v: Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(
            v["kind"], "capability_unavailable",
            "{url} body: {}",
            res.body
        );
        assert!(
            v["hint"]
                .as_str()
                .is_some_and(|h| h.contains("multipart/x-mixed-replace")),
            "{url} expected multipart/x-mixed-replace sibling hint, got: {}",
            res.body
        );
    }

    // 3. Multi-track `+` command enforces strictest-ring policy across tracks for `Lan`
    let combo_denied = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display.capture width=640 every 30hz + playback.samples as mp4"),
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

    // 1. `watch display.capture hw=off bitrate=2M as mp4` parses cleanly
    //    and enforces `local` policy (`403` from LAN, `501` on local FixtureAdapter).
    let lan_mp4 = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display.capture hw=off bitrate=2M as mp4"),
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
        &s2_get_url("watch display.capture hw=off bitrate=2M as mp4"),
        &[],
        None,
    )
    .await;
    assert_eq!(local_mp4.status, 501, "body: {}", local_mp4.body);
    let local_v: Value = serde_json::from_str(&local_mp4.body).unwrap();
    assert_eq!(local_v["kind"], "capability_unavailable");

    // 2. Invalid `hw=turbo` returns `400` with helpful hint
    let bad_hw = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display.capture hw=turbo as mp4"),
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

    // Invalid `bitrate=fast` also returns `400` with helpful hint
    let bad_br = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch display.capture bitrate=fast as mp4"),
        &[],
        None,
    )
    .await;
    assert_eq!(bad_br.status, 400, "body: {}", bad_br.body);
    let bad_br_v: Value = serde_json::from_str(&bad_br.body).unwrap();
    assert_eq!(bad_br_v["kind"], "parse");

    // 3. File media pipelines strictly enforce `system.file.read` local ring for LAN callers
    for cmd in [
        "watch 'file://./clipboard.mkv' hw=auto bitrate=4M as mp4",
        "watch 'file://./clipboard.mkv' audio=off video=on loop=true hw=on bitrate=2.5M as mp4",
        "watch 'file://./clipboard.mkv' width=640 audio=on loop=true hw=off bitrate=1500k as mp4",
    ] {
        let lan_file = http_request(
            srv.addr,
            "GET",
            &s2_get_url(cmd),
            &[("X-Forwarded-For", "192.168.1.250")],
            None,
        )
        .await;
        assert_eq!(lan_file.status, 403, "{cmd} body: {}", lan_file.body);
        let lan_file_v: Value = serde_json::from_str(&lan_file.body).unwrap();
        assert_eq!(lan_file_v["kind"], "policy_denied");
        assert_eq!(lan_file_v["namespace"], "system.file.read");
        assert_eq!(lan_file_v["verb"], "stream");
        assert_eq!(lan_file_v["required_ring"], "local");
        assert_eq!(lan_file_v["caller_ring"], "lan");
    }
}

#[tokio::test]
async fn setup_endpoint_and_exec_setup_return_report_and_validate_category() {
    let srv = spawn_fixture_server().await;

    // 1. GET /api/v1/s2?c=setup (unfiltered)
    let res = http_request(srv.addr, "GET", &s2_get_url("setup"), &[], None).await;
    assert_eq!(res.status, 200, "body: {}", res.body);
    let v: Value = serde_json::from_str(&res.body).unwrap();
    assert_eq!(v["kind"], "setup");
    assert_eq!(v["host"], "node-zero");
    assert_eq!(v["ready_for_core"], true);
    assert_eq!(v["ready_for_fleet"], true);
    assert!(v["items"].is_array());
    let typed: s2_spec::SetupReport = serde_json::from_str(&res.body).unwrap();
    assert_eq!(typed.host, "node-zero");
    assert!(typed.ready_for_core);

    // 2. GET /api/v1/s2?c=setup%20network
    let cat_res = http_request(srv.addr, "GET", &s2_get_url("setup network"), &[], None).await;
    assert_eq!(cat_res.status, 200, "body: {}", cat_res.body);
    let cat_v: Value = serde_json::from_str(&cat_res.body).unwrap();
    assert_eq!(cat_v["kind"], "setup");
    assert_eq!(cat_v["host"], "node-zero");
    assert!(cat_v["items"].is_array());

    // 3. Invalid category returns 400 with helpful hint
    let bad_res = http_request(srv.addr, "GET", &s2_get_url("setup bogus"), &[], None).await;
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
        bad_v["hint"].as_str().is_some_and(|h| h.contains("network")
            && h.contains("privileges")
            && h.contains("daemon")),
        "expected category hint: {}",
        bad_res.body
    );

    // 4. POST /api/v1/s2 {"cmd": "setup"} works seamlessly
    let exec_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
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

    use s2_engine::{
        ComputeAdapter, DesktopAdapter, DeviceAdapter, HostAdapter, MetaAdapter, NetworkAdapter,
        PackagesAdapter, PowerAdapter, RuntimeAdapter, StorageAdapter,
    };
    impl HostAdapter for DegradedServicesAdapter {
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
    }

    impl ComputeAdapter for DegradedServicesAdapter {
        fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
            Ok(Vec::new())
        }
    }

    impl StorageAdapter for DegradedServicesAdapter {
        fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
            Ok(Vec::new())
        }
    }

    impl DeviceAdapter for DegradedServicesAdapter {
        fn devices(
            &self,
        ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
            Ok((Vec::new(), Vec::new()))
        }
    }

    impl RuntimeAdapter for DegradedServicesAdapter {
        fn services(&self, _: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
            Err(S2Error::Adapter("dbus permission denied".into()))
        }

        fn service_dependencies(&self) -> Result<Vec<s2_spec::ServiceDependency>, S2Error> {
            Ok(Vec::new())
        }

        fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
            Ok(Vec::new())
        }
    }

    impl NetworkAdapter for DegradedServicesAdapter {
        fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
            Ok(Vec::new())
        }
    }

    impl PowerAdapter for DegradedServicesAdapter {}

    impl PackagesAdapter for DegradedServicesAdapter {}

    impl DesktopAdapter for DegradedServicesAdapter {}

    impl MetaAdapter for DegradedServicesAdapter {
        fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
            Ok(Vec::new())
        }
    }

    impl s2_engine::MediaAdapter for DegradedServicesAdapter {
        fn media_host(&self) -> String {
            s2_engine::HostAdapter::info(self).adapter_id
        }
    }

    let engine = Arc::new(S2Engine::isolated(Arc::new(DegradedServicesAdapter)));
    let srv = spawn_server(engine, ServeOptions::default()).await;

    // 1. GET /api/v1/s2?c=doctor -> indeterminate + partial coverage + gap reason
    let doc = http_request(srv.addr, "GET", &s2_get_url("doctor"), &[], None).await;
    assert_eq!(doc.status, 200, "body: {}", doc.body);
    let doc_v: Value = serde_json::from_str(&doc.body).unwrap();
    assert_eq!(doc_v["health"], "indeterminate");
    assert_eq!(doc_v["coverage"]["state"], "partial");
    assert_eq!(doc_v["coverage"]["degraded_domains"], 1);
    assert_eq!(doc_v["total_checks_evaluated"], 0);

    // 2. GET /api/v1/s2?c=this -> indeterminate + partial coverage
    let this_r = http_request(srv.addr, "GET", &s2_get_url("this"), &[], None).await;
    assert_eq!(this_r.status, 200);
    let this_v: Value = serde_json::from_str(&this_r.body).unwrap();
    assert_eq!(this_v["health"], "indeterminate");
    assert_eq!(this_v["coverage"]["state"], "partial");

    // 3. GET /api/v1/s2?c=card -> indeterminate + partial coverage
    let card_r = http_request(srv.addr, "GET", &s2_get_url("card"), &[], None).await;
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
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    ));
    engine.set_policy(s2_spec::CapabilityPolicy::for_posture(
        s2_spec::PolicyPosture::OpenLanRead,
    ));
    let srv = spawn_server(engine, ServeOptions::default()).await;
    let lan_headers = [
        ("Content-Type", "application/json"),
        ("X-Forwarded-For", "192.168.1.250"),
    ];

    // 1. Unverified LAN caller cannot mutate services via POST /api/v1/s2
    let live_stop = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"service/Spooler do stop"}"#),
    )
    .await;
    assert_eq!(live_stop.status, 403, "body: {}", live_stop.body);
    assert!(live_stop.body.contains("policy_denied"));

    // 2. Dry-run planning remains allowed for non-mutating inspection
    let dry_stop = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"service/Spooler plan stop"}"#),
    )
    .await;
    assert_eq!(dry_stop.status, 200, "body: {}", dry_stop.body);

    // 3. Unverified LAN caller cannot proxy remote mutations via fleet command
    let lan_proxy = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"fleet/peer-a service/Spooler do stop"}"#),
    )
    .await;
    assert_eq!(lan_proxy.status, 403, "body: {}", lan_proxy.body);
    assert!(lan_proxy.body.contains("policy_denied"));

    // 4. Even if policy sets `system.services` write=lan, unverified LAN callers stay blocked
    let put_pol = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
        &[("Content-Type", "application/json")],
        Some(r#"{"namespace":"system.services","write":"lan"}"#),
    )
    .await;
    assert_eq!(put_pol.status, 200, "body: {}", put_pol.body);
    let still_blocked = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"service/Spooler do stop"}"#),
    )
    .await;
    assert_eq!(still_blocked.status, 403, "body: {}", still_blocked.body);
    assert!(still_blocked.body.contains("verified Koi mesh identity"));
}

#[tokio::test]
async fn s2_04_versioned_wire_query_protocol_and_capability_caller_ring_reconciliation() {
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    ));
    engine.set_policy(s2_spec::CapabilityPolicy::for_posture(
        s2_spec::PolicyPosture::OpenLanRead,
    ));
    let srv = spawn_server(engine, ServeOptions::default()).await;

    for (body, status) in [
        (
            json!({"version":1,"resource":"system.service.inventory"}),
            426,
        ),
        (
            json!({"domain":"system.service.inventory","wire_query":{}}),
            400,
        ),
        (json!({"resource":"service.inventory","wire_query":{}}), 400),
        (json!({"cmd":"card","resource":"system.host.card"}), 400),
        (json!({"c":"card"}), 400),
    ] {
        let response = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &[("Content-Type", "application/json")],
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(response.status, status, "{body}");
    }
    let hidden = http_request(
        srv.addr,
        "GET",
        "/api/v1/proto/system.process.inventory",
        &[("X-Forwarded-For", "192.168.1.251")],
        None,
    )
    .await;
    assert_eq!(hidden.status, 404);
    assert!(!hidden.body.contains("exe_path"));

    let v2 = json!({"version":2,"resource":"system.audio.playback.inventory","wire_query":{"select":["id"],"take":1}});
    let reply = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&v2.to_string()),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let result: Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(result["domain"], "system.audio.playback.inventory");
    assert_eq!(result["count"], 1);
    for domain in [
        "system.audio.recording.inventory",
        "system.audio.recording.default",
        "system.audio",
        "system.clipboard.content",
        "system.console.screen",
    ] {
        let body = json!({"version":2,"resource":domain}).to_string();
        let denied = http_request(
            srv.addr,
            "POST",
            "/api/v1/s2",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", "192.168.1.251"),
            ],
            Some(&body),
        )
        .await;
        assert_eq!(denied.status, 403, "{domain}: {}", denied.body);
    }
    // 1. Versioned WireQuery v2 succeeds on POST /api/v1/s2
    let service_body = json!({
        "version": s2_spec::RESOURCE_QUERY_PROTOCOL_VERSION,
        "resource": "system.service.inventory",
        "wire_query": {
            "filter": { "field": "status", "op": "eq", "value": "up" },
            "order_by": [{ "field": "working_set_mb", "dir": "desc" }],
            "take": 2,
            "select": ["id", "status", "working_set_mb"]
        },
        "details": false
    })
    .to_string();
    let service_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&service_body),
    )
    .await;
    assert_eq!(service_res.status, 200, "body: {}", service_res.body);
    let service_json: Value = serde_json::from_str(&service_res.body).unwrap();
    assert_eq!(service_json["kind"], "query_result");
    assert_eq!(service_json["count"], 2);
    assert_eq!(service_json["rows"][0]["id"], "EventLog");
    assert_eq!(service_json["rows"][1]["id"], "RpcSs");

    // 2. Unsupported version 99 -> HTTP 426 Upgrade Required + kind: "unsupported_version"
    let v99_body = json!({
        "version": 99,
        "resource": "system.service.inventory",
        "wire_query": {}
    })
    .to_string();
    let v99_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&v99_body),
    )
    .await;
    assert_eq!(v99_res.status, 426, "body: {}", v99_res.body);
    let v99_json: Value = serde_json::from_str(&v99_res.body).unwrap();
    assert_eq!(v99_json["kind"], "unsupported_version");

    // 3. Capability reconciliation honors caller trust ring across GET /api/v1/s2
    //    AND POST /api/v1/s2 `describe display.capture`
    let local_caps = http_request(
        srv.addr,
        "GET",
        &s2_get_url("system.capability.inventory where namespace=system.display.capture"),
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
        &s2_get_url("system.capability.inventory where namespace=system.display.capture"),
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
        "/api/v1/s2",
        &[
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.168.1.99"),
        ],
        Some(r#"{"cmd":"capability.inventory where namespace=system.display.capture"}"#),
    )
    .await;
    assert_eq!(lan_desc.status, 200, "body: {}", lan_desc.body);
    let lan_desc_v: Value = serde_json::from_str(&lan_desc.body).unwrap();
    assert_eq!(lan_desc_v["rows"][0]["status"], "permission_denied");
    assert_eq!(lan_desc_v["rows"][0]["caller_permitted"], false);

    // 4. Read-only daemon clamps Exec actions to permission_denied while keeping Rw readable
    let ro_srv = spawn_fleet_server(ServeOptions {
        read_only: true,
        ..ServeOptions::default()
    })
    .await;
    let ro_sync = http_request(
        ro_srv.addr,
        "GET",
        &s2_get_url("system.capability.inventory where namespace=system.clock.sync"),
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
        &s2_get_url("system.capability.inventory where namespace=system.audio.playback.volume"),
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
    use s2_spec::{CardMode, FleetFailureKind, MachineCard, ResourceWireQuery};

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
            S2Engine::isolated(Arc::new(s2_engine::FixtureAdapter)).execute_str(cmd)
        }
        fn supports_wire_query(&self) -> bool {
            true
        }
        fn remote_wire_query(
            &self,
            _peer: &MachineCard,
            req: &ResourceWireQuery,
        ) -> Result<S2Response, (FleetFailureKind, String)> {
            let domain = req.resource;
            S2Engine::isolated(Arc::new(s2_engine::FixtureAdapter))
                .execute_wire_query_with_details(
                    domain,
                    req.wire_query.clone(),
                    req.point_key.as_deref(),
                    req.details,
                )
                .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
        }
    }

    let engine = Arc::new(S2Engine::isolated_with_fleet(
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
    let full_cmd = format!("system.service.inventory {query_tail}");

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

    // Surface 2a: HTTP GET /api/v1/s2?c=services...
    let get_url = s2_get_url(&full_cmd);
    let get_res = http_request(addr, "GET", &get_url, &[], None).await;
    assert_eq!(get_res.status, 200, "body: {}", get_res.body);
    let get_v: Value = serde_json::from_str(&get_res.body).unwrap();
    assert_eq!(get_v["rows"], Value::Array(expected_rows.clone()));

    // Surface 2b: HTTP POST /api/v1/s2 (c)
    let exec_cmd_body = json!({"cmd": full_cmd}).to_string();
    let exec_cmd_res = http_request(
        addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&exec_cmd_body),
    )
    .await;
    assert_eq!(exec_cmd_res.status, 200, "body: {}", exec_cmd_res.body);
    let exec_cmd_v: Value = serde_json::from_str(&exec_cmd_res.body).unwrap();
    assert_eq!(exec_cmd_v["rows"], Value::Array(expected_rows.clone()));

    // Surface 2c: HTTP POST /api/v1/s2 (versioned WireQuery)
    let parsed_dq = parse_domain_query_str(ResourcePath::SERVICE_INVENTORY, query_tail).unwrap();
    let wire_body = serde_json::to_string(&ResourceWireQuery::new(
        ResourcePath::SERVICE_INVENTORY,
        None,
        parsed_dq.wire_query,
        false,
    ))
    .unwrap();
    let exec_wire_res = http_request(
        addr,
        "POST",
        "/api/v1/s2",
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

    // Surface 4: Watch initial snapshot (`watch system.service.inventory where status=up orderby working_set_mb desc take 2 select id,status,working_set_mb`)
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

    // Surface 5: Fleet fixture (`fleet/all ...` AND `fleet/all global ...`)
    match engine
        .execute_str(&format!("fleet/all {full_cmd}"))
        .unwrap()
    {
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
        .execute_str(&format!("fleet/all global {full_cmd}"))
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
        ResourceWireQuery,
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
                storage_buses: vec!["nvme".into()],
                caps: vec!["systemd".into()],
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
                domain: "system.compute.memory.inventory".into(),
                archetype: "pool_and_claims".into(),
                count: 2,
                total_unfiltered: 2,
                rows: vec![
                    serde_json::to_value(dram).unwrap(),
                    serde_json::to_value(vram).unwrap(),
                ],
                details: true,
                evidence: None,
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
            if cmd == "power.readiness" {
                assert_eq!(peer.trust, CardTrust::Verified);
                let mut resp = Self::pools_resp(18);
                if let S2Response::QueryResult { domain, rows, .. } = &mut resp {
                    *domain = "system.power.readiness".into();
                    *rows = vec![serde_json::json!({
                        "workload": "review",
                        "workload_reason": "Running on battery.",
                        "observed_at_ms": SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
                    })];
                }
                return Ok(resp);
            }
            self.remote_wire_query(
                peer,
                &ResourceWireQuery::new(
                    ResourcePath::resolve(cmd).unwrap(),
                    None,
                    WireQuery::default(),
                    true,
                ),
            )
            .map_err(|(_, msg)| S2Error::Adapter(msg))
        }

        fn supports_wire_query(&self) -> bool {
            true
        }

        fn remote_wire_query(
            &self,
            peer: &MachineCard,
            _req: &ResourceWireQuery,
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
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(DemoWorkloadFleet {
            unverified_queries: Arc::clone(&unverified_queries),
        }),
    ));
    // Strictly read-only daemon mode: workload recommendation MUST remain allowed!
    let srv = spawn_server(
        engine,
        ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        },
    )
    .await;

    // 1. GET /api/v1/s2?c=fleet/all%20suitable%20inference%20vram=12GiB%20ram=16GiB
    let get_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("fleet/all suitable inference vram=12GiB ram=16GiB"),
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

    // 2. POST /api/v1/s2 {"cmd":"fleet/all suitable inference vram=12GiB ram=16GiB"}
    let exec_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"fleet/all suitable inference vram=12GiB ram=16GiB"}"#),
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
            "arguments": { "cmd": "fleet/all suitable inference vram=12GiB ram=16GiB" }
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
                vec![
                    WorkloadReasonCode::EligibleBestCandidate,
                    WorkloadReasonCode::PowerReview
                ],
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
}

#[tokio::test]
async fn web_console_get_formats_sse_watch_and_local_privacy_ring() {
    let srv = spawn_fixture_server().await;

    // 1. Default JSON read on GET /api/v1/s2?c=console
    let json_res = http_request(srv.addr, "GET", &s2_get_url("console.screen"), &[], None).await;
    assert_eq!(json_res.status, 200, "body: {}", json_res.body);
    let json_val: Value = serde_json::from_str(&json_res.body).unwrap();
    assert_eq!(json_val["kind"], "namespace_read");
    assert_eq!(json_val["node_kind"], "property");
    assert_eq!(json_val["sensitivity"], "secret");
    assert_eq!(json_val["namespace"], "system.console.screen");
    assert_eq!(json_val["value"]["type"], "console_screen");
    assert_eq!(json_val["value"]["id"], "tty1");

    // 2. Accept: text/plain -> raw plain UTF-8 text + Cache-Control: no-store
    let plain_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("console.screen"),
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
        &s2_get_url("console.screen"),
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
        &s2_get_url("console.screen"),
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
        &s2_get_url_with("console.screen", "mime=image/png&format=raw"),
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

    // 6. Slash-keyed VT and LinqR console.inventory collection
    let tty2_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("console/tty2.screen"),
        &[],
        None,
    )
    .await;
    assert_eq!(tty2_res.status, 200, "body: {}", tty2_res.body);
    let tty2_val: Value = serde_json::from_str(&tty2_res.body).unwrap();
    assert_eq!(tty2_val["value"]["id"], "tty2");

    let vts_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("console.inventory where active=true"),
        &[],
        None,
    )
    .await;
    assert_eq!(vts_res.status, 200, "body: {}", vts_res.body);
    let vts_val: Value = serde_json::from_str(&vts_res.body).unwrap();
    assert_eq!(vts_val["count"], 1);
    assert_eq!(vts_val["rows"][0]["id"], "tty1");

    // 7. GET /api/v1/s2?c=watch%20console... SSE stream emits `event: console_diff`
    let sse_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch console.screen every 100ms within 250ms"),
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

    // 8. watch console/tty2 SSE stream targets tty2
    let sse_tty2 = http_request(
        srv.addr,
        "GET",
        &s2_get_url("watch console/tty2.screen every 100ms within 250ms"),
        &[],
        None,
    )
    .await;
    assert_eq!(sse_tty2.status, 200, "body: {}", sse_tty2.body);
    assert!(sse_tty2.body.contains("event: console_diff"));
    assert!(sse_tty2.body.contains("\"id\":\"tty2\""));

    // 9. Remote LAN caller (`X-Forwarded-For`) gets 403 policy_denied on BOTH read and watch!
    for cmd in [
        "console",
        "console/tty1",
        "watch console.screen",
        "watch console/tty1.screen",
    ] {
        let denied = http_request(
            srv.addr,
            "GET",
            &s2_get_url(cmd),
            &[("X-Forwarded-For", "192.168.1.55")],
            None,
        )
        .await;
        assert_eq!(
            denied.status, 403,
            "expected 403 policy_denied for remote LAN caller on `{cmd}`, got {} ({})",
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
        NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceSensitivity, NamespaceValue,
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
                storage_buses: vec!["nvme".into()],
                caps: vec![
                    "system.compute.memory.inventory".into(),
                    "display".into(),
                    "console".into(),
                ],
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
                    "https://s2.peer-console.internal",
                    "none",
                    0,
                ),
                Self::peer_card("peer-locked", CardTrust::Ambient, "", "none", 0),
            ])
        }

        fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
            match (peer.id.as_str(), cmd) {
                ("peer-gui", "display.inventory") => Ok(S2Response::QueryResult {
                    domain: "system.display.inventory".into(),
                    archetype: "display_monitors".into(),
                    count: 1,
                    total_unfiltered: 1,
                    rows: vec![json!({"id": "mon-1", "width": 1920, "height": 1080})],
                    details: false,
                    evidence: None,
                    applied_wire_query: WireQuery::default(),
                }),
                ("peer-tty", "display.inventory") => Ok(S2Response::QueryResult {
                    domain: "system.display.inventory".into(),
                    archetype: "display_monitors".into(),
                    count: 0,
                    total_unfiltered: 0,
                    rows: Vec::new(),
                    details: false,
                    evidence: None,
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
                ("peer-locked", "console") => Err(S2Error::PolicyDenied(Box::new(PolicyDenial {
                    namespace: "system.console".into(),
                    verb: "read".into(),
                    required_ring: "local".into(),
                    caller_ring: "lan".into(),
                    message: "console is local-only".into(),
                    hint: "grant mesh read".into(),
                }))),
                _ => Err(S2Error::Adapter("unsupported remote command".into())),
            }
        }
    }

    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(WallTestFleet),
    ));
    let srv = spawn_server(
        engine,
        ServeOptions {
            read_only: true,
            ..ServeOptions::default()
        },
    )
    .await;

    // 0. Endpoint directory advertises GET /api/v1/tile/{target}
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
            .get("GET /api/v1/tile/{target}")
            .is_some()
    );

    // 1. Loopback GET /api/v1/tile/this -> 200, Cache-Control: no-store, kind: "pixel" with valid base64 data URL
    let local_res = http_request(srv.addr, "GET", "/api/v1/tile/this", &[], None).await;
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

    // 2. Remote X-Forwarded-For LAN caller hitting GET /api/v1/tile/this MUST NOT leak pixel or console data
    let remote_local = http_request(
        srv.addr,
        "GET",
        "/api/v1/tile/this",
        &[("X-Forwarded-For", "192.168.1.99")],
        None,
    )
    .await;
    assert_eq!(remote_local.status, 200, "body: {}", remote_local.body);
    assert_eq!(
        remote_local
            .headers
            .get("cache-control")
            .map(String::as_str),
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

    // 3. A local browser must use the member relay for this peer's preview.
    let gui_res = http_request(srv.addr, "GET", "/api/v1/tile/peer-gui", &[], None).await;
    assert_eq!(gui_res.status, 200, "body: {}", gui_res.body);
    let gui_val: Value = serde_json::from_str(&gui_res.body).unwrap();
    assert_eq!(gui_val["kind"], "pixel");
    assert_eq!(
        gui_val["image_url"].as_str(),
        Some("/api/v1/member/peer-gui/s2?c=display.preview&format=raw")
    );

    // 4. Verified headless remote peer -> live text-mode console tile
    let tty_res = http_request(srv.addr, "GET", "/api/v1/tile/peer-tty", &[], None).await;
    assert_eq!(tty_res.status, 200, "body: {}", tty_res.body);
    let tty_val: Value = serde_json::from_str(&tty_res.body).unwrap();
    assert_eq!(tty_val["kind"], "console");
    assert_eq!(tty_val["console"]["id"], "tty1");
    assert_eq!(tty_val["console"]["lines"][1], "peer-tty login: ");

    // 5. Locked remote peer -> honest telemetry fallback with policy_denied reason
    let locked_res = http_request(srv.addr, "GET", "/api/v1/tile/peer-locked", &[], None).await;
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
        "/api/v1/tile/peer-tty",
        &[("X-Forwarded-For", "192.168.1.99")],
        None,
    )
    .await;
    assert_eq!(lan_proxy.status, 200, "body: {}", lan_proxy.body);
    let lan_proxy_val: Value = serde_json::from_str(&lan_proxy.body).unwrap();
    assert_eq!(lan_proxy_val["kind"], "telemetry");
    assert!(lan_proxy_val.get("console").is_none());

    // 7. Unknown peer -> 404 not_found
    let missing_res = http_request(srv.addr, "GET", "/api/v1/tile/no-such-host", &[], None).await;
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

    // 2. Kernel consoles belong in the host-aware Cards and Live panels.
    assert!(!INDEX_HTML.contains("data-cmd=\"console."));
    assert!(!INDEX_HTML.contains("<option value=\"console.screen\""));
    assert!(APP_JS.contains("noKernelConsole(host)"));
    assert!(INDEX_HTML.contains("data-cmd=\"power.policy plan awake\""));
    assert!(INDEX_HTML.contains("data-cmd=\"updates plan install\""));
    assert!(INDEX_HTML.contains("data-cmd=\"suggestions where installable=true plan install\""));
    assert!(INDEX_HTML.contains("data-cmd=\"package plan refresh and upgrade\""));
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
    ] {
        assert!(
            APP_JS.contains(sym),
            "app.js missing required console symbol `{sym}`"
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
    let stop_body = json!({"cmd": "service/Spooler do stop"}).to_string();
    let locked_mut = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&stop_body),
    )
    .await;
    assert_eq!(locked_mut.status, 403, "body: {}", locked_mut.body);
    let locked_v: Value = serde_json::from_str(&locked_mut.body).unwrap();
    assert_eq!(locked_v["kind"], "locked");

    // plan preview remains permitted while locked
    let dry_body = json!({"cmd": "service/Spooler plan stop"}).to_string();
    let dry_res = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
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
        "/api/v1/policy",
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
        "/api/v1/policy",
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
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(&stop_body),
    )
    .await;
    assert_eq!(live_mut.status, 200, "body: {}", live_mut.body);

    // Re-engaging safety lock from localhost blocks mutations again
    let local_relock = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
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
        "/api/v1/s2",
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
        "/api/v1/policy",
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
        Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter))),
        ServeOptions {
            read_only: false,
            initial_locked: true,
        },
    )
    .await;

    let power_res = http_request(srv.addr, "GET", &s2_get_url("get system.power"), &[], None).await;
    assert_eq!(power_res.status, 200, "body: {}", power_res.body);
    let power_v: Value = serde_json::from_str(&power_res.body).unwrap();
    assert_eq!(power_v["kind"], "namespace_read");
    assert_eq!(power_v["node_kind"], "subtree");
    assert_eq!(power_v["namespace"], "system.power");
    assert_eq!(power_v["value"]["entries"]["reboot_required"], true);
    assert_eq!(power_v["value"]["entries"]["supports_suspend"], true);
    assert!(power_v["value"]["entries"]["wol_nics"].is_array());

    let sess_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("get system.session.uptime"),
        &[],
        None,
    )
    .await;
    assert_eq!(sess_res.status, 200, "body: {}", sess_res.body);
    let sess_v: Value = serde_json::from_str(&sess_res.body).unwrap();
    assert_eq!(sess_v["kind"], "namespace_read");
    assert_eq!(sess_v["node_kind"], "property");
    assert_eq!(sess_v["namespace"], "system.session.uptime");
    assert_eq!(sess_v["value"]["type"], "integer");
    assert_eq!(sess_v["value"]["value"], 3720);

    let sub_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("get system.substrate"),
        &[],
        None,
    )
    .await;
    assert_eq!(sub_res.status, 200, "body: {}", sub_res.body);
    let sub_v: Value = serde_json::from_str(&sub_res.body).unwrap();
    assert_eq!(sub_v["kind"], "namespace_read");
    assert_eq!(sub_v["node_kind"], "subtree");
    assert_eq!(sub_v["namespace"], "system.substrate");
    assert!(sub_v["value"]["entries"]["pid"].as_u64().unwrap_or(0) > 0);
    assert!(sub_v["value"]["entries"]["version"].is_string());

    // 2. POST /api/v1/s2 system.power do reboot: dry_run works while locked
    let dry_reboot = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"system.power do reboot","dry_run":true}"#),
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
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"system.power do reboot"}"#),
    )
    .await;
    assert_eq!(locked_reboot.status, 403, "body: {}", locked_reboot.body);
    let locked_v: Value = serde_json::from_str(&locked_reboot.body).unwrap();
    assert_eq!(locked_v["kind"], "locked");

    // 4. Unlock locally -> live reboot succeeds
    let unlock = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
        &[("Content-Type", "application/json")],
        Some(r#"{"locked":false}"#),
    )
    .await;
    assert_eq!(unlock.status, 200, "body: {}", unlock.body);

    let live_reboot = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"system.power do reboot"}"#),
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
        Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter))),
        ServeOptions {
            read_only: true,
            initial_locked: false,
        },
    )
    .await;

    let ro_dry = http_request(
        ro_srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"system.power do reboot","dry_run":true}"#),
    )
    .await;
    assert_eq!(ro_dry.status, 200, "body: {}", ro_dry.body);

    let ro_live = http_request(
        ro_srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"system.power do reboot"}"#),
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

    fn remote_exec(&self, peer: &s2_spec::MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
        if peer.id == "peer-wol" && cmd.trim().eq_ignore_ascii_case("get power") {
            let mut entries = BTreeMap::new();
            entries.insert("reboot_required".into(), json!(false));
            entries.insert(
                "wol_nics".into(),
                json!([
                    {
                        "interface": "enp3s0",
                        "mac": "12:22:33:44:55:66",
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
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(provider),
    ));
    // Reading the cache is passive. Only the peer below is learned from fleet traffic.
    assert!(engine.wol_cache().list().is_empty());
    engine
        .wol_cache()
        .record_host_nics("node-zero", None, &engine.adapter().wol_nics().unwrap())
        .unwrap();
    let srv = spawn_server(
        engine,
        ServeOptions {
            read_only: false,
            initial_locked: true,
        },
    )
    .await;

    // 1. The local cache exposes the seeded fixture NIC.
    let wol_res = http_request(
        srv.addr,
        "GET",
        &s2_get_url("get power.wake_on_lan.cache"),
        &[],
        None,
    )
    .await;
    assert_eq!(wol_res.status, 200, "body: {}", wol_res.body);
    let wol_v: Value = serde_json::from_str(&wol_res.body).unwrap();
    assert_eq!(wol_v["domain"], "system.power.wake_on_lan.cache");
    let entries = wol_v["rows"].as_array().expect("entries array");
    assert!(
        entries
            .iter()
            .any(|e| e["hostname"] == "node-zero" && e["mac"] == "aa:bb:cc:dd:ee:01"),
        "expected node-zero seeded in wol_cache: {entries:?}"
    );

    // 2. POST /api/v1/s2 power plan wake node-zero works even while locked
    let dry_wake = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"power do wake node-zero","dry_run":true}"#),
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
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"power do wake node-zero","dry_run":false}"#),
    )
    .await;
    assert_eq!(locked_wake.status, 403, "body: {}", locked_wake.body);
    let locked_v: Value = serde_json::from_str(&locked_wake.body).unwrap();
    assert_eq!(locked_v["kind"], "locked");

    // 4. Unverified LAN caller is rejected on live wake (403 policy_denied)
    let lan_wake = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[
            ("Content-Type", "application/json"),
            ("X-Forwarded-For", "192.168.1.250"),
        ],
        Some(r#"{"cmd":"power do wake node-zero"}"#),
    )
    .await;
    assert_eq!(lan_wake.status, 403, "body: {}", lan_wake.body);
    let lan_v: Value = serde_json::from_str(&lan_wake.body).unwrap();
    assert_eq!(lan_v["kind"], "policy_denied");

    // 5. Opportunistic learning via POST /api/v1/s2 {"cmd": "fleet/peer-wol get power"}
    let peer_power = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"fleet/peer-wol get power"}"#),
    )
    .await;
    assert_eq!(peer_power.status, 200, "body: {}", peer_power.body);

    let wol_after = http_request(
        srv.addr,
        "GET",
        &s2_get_url("get power.wake_on_lan.cache"),
        &[],
        None,
    )
    .await;
    assert_eq!(wol_after.status, 200);
    let wol_after_v: Value = serde_json::from_str(&wol_after.body).unwrap();
    let after_entries = wol_after_v["rows"].as_array().expect("entries array");
    assert!(
        after_entries
            .iter()
            .any(|e| e["hostname"] == "peer-wol" && e["mac"] == "12:22:33:44:55:66"),
        "expected peer-wol learned from fleet exec: {after_entries:?}"
    );

    let peer_dry_wake = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &[("Content-Type", "application/json")],
        Some(r#"{"cmd":"power do wake peer-wol","dry_run":true}"#),
    )
    .await;
    assert_eq!(peer_dry_wake.status, 200, "body: {}", peer_dry_wake.body);
    let peer_wake_v: Value = serde_json::from_str(&peer_dry_wake.body).unwrap();
    assert_eq!(peer_wake_v["current"]["mac"], "12:22:33:44:55:66");

    // 6. Opportunistic learning also works via GET /api/v1/s2?c=fleet/peer-wol%20get%20power
    let get_peer_power = http_request(
        srv.addr,
        "GET",
        &s2_get_url("fleet/peer-wol get power"),
        &[],
        None,
    )
    .await;
    assert_eq!(get_peer_power.status, 200, "body: {}", get_peer_power.body);
}

#[tokio::test]
async fn hostname_preview_explains_mesh_denial_and_rechecks_a_narrow_grant() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    let member =
        spawn_router(build_router(engine.clone()).layer(axum::Extension(Ingress(TrustRing::Mesh))))
            .await;
    let headers = [("Content-Type", "application/json")];
    let preview = r#"{"cmd":"plan set hostname new-node"}"#;
    let apply = r#"{"cmd":"set hostname new-node"}"#;
    let post = |cmd| http_request(member.addr, "POST", "/api/v1/s2", &headers, Some(cmd));

    let plan = post(preview).await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let body: Value = serde_json::from_str(&plan.body).unwrap();
    assert_eq!(body["outcome"], "planned_dry_run");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("maximum allowed ring: `local`")
    );
    let denied = post(apply).await;
    assert_eq!(denied.status, 403);
    let body: Value = serde_json::from_str(&denied.body).unwrap();
    assert_eq!(body["caller_ring"], "mesh");
    assert_eq!(body["required_ring"], "local");
    assert_eq!(body["verb"], "write");

    let default_policy = engine.policy();
    let mut policy = default_policy.clone();
    policy
        .overrides
        .entry("system.host.name".into())
        .or_default()
        .write = Some(TrustRing::Mesh);
    engine.set_policy(policy);
    let plan = post(preview).await;
    assert_eq!(plan.status, 200);
    assert!(!plan.body.contains("blocked"));
    let applied = post(apply).await;
    assert_eq!(applied.status, 200, "{}", applied.body);
    let body: Value = serde_json::from_str(&applied.body).unwrap();
    assert_eq!(body["outcome"], "applied");
    assert!(!body["message"].as_str().unwrap().contains("restart"));
    engine.set_policy(default_policy);
    assert_eq!(post(apply).await.status, 403);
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
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(MockWolAndMeshFleetProvider { koi }),
    ));
    let router = build_router(engine);
    let member = spawn_router(
        router
            .clone()
            .layer(axum::Extension(Ingress(TrustRing::Mesh))),
    )
    .await;
    let srv = spawn_router(router).await;

    let mesh_headers = [
        ("Content-Type", "application/json"),
        ("X-Forwarded-For", "127.0.0.1"),
    ];
    let lan_headers = [
        ("Content-Type", "application/json"),
        ("X-Forwarded-For", "10.42.0.50"),
    ];

    // 1. Under default `trusted_mesh`, remote Mesh caller is denied live reboot (run=local)
    let denied_before = http_request(
        member.addr,
        "POST",
        "/api/v1/s2",
        &mesh_headers,
        Some(r#"{"cmd":"system.power do reboot"}"#),
    )
    .await;
    assert_eq!(denied_before.status, 403, "body: {}", denied_before.body);
    let denied_v: Value = serde_json::from_str(&denied_before.body).unwrap();
    assert_eq!(denied_v["kind"], "policy_denied");
    assert_eq!(denied_v["caller_ring"], "mesh");
    assert_eq!(denied_v["required_ring"], "local");

    // 2. Switch posture to `trusted_mesh_ops` via PUT /api/v1/policy (from localhost)
    let put_ops = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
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
        "/api/v1/policy",
        &[("Content-Type", "application/json")],
        Some(r#"{"posture":"mesh_ops"}"#),
    )
    .await;
    assert_eq!(put_alias.status, 200, "body: {}", put_alias.body);
    let alias_v: Value = serde_json::from_str(&put_alias.body).unwrap();
    assert_eq!(alias_v["policy"]["posture"], "trusted_mesh_ops");

    // 3. Verified remote Mesh caller can now execute live `system.power.reboot`
    let mesh_reboot = http_request(
        member.addr,
        "POST",
        "/api/v1/s2",
        &mesh_headers,
        Some(r#"{"cmd":"system.power do reboot"}"#),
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
        member.addr,
        "GET",
        &s2_get_url("get clipboard"),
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
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"system.power do reboot"}"#),
    )
    .await;
    assert_eq!(lan_reboot.status, 403, "body: {}", lan_reboot.body);
    let lan_reboot_v: Value = serde_json::from_str(&lan_reboot.body).unwrap();
    assert_eq!(lan_reboot_v["kind"], "policy_denied");
    assert_eq!(lan_reboot_v["caller_ring"], "lan");

    let lan_wake = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"power do wake node-zero"}"#),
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

    // 3. GET /api/v1/s2?c=system.package.inventory%20where%20name%20~%20open -> 200 JSON filtered packages
    let pkgs = http_request(
        srv.addr,
        "GET",
        "/api/v1/s2?c=system.package.inventory%20where%20name%20~%20open",
        &[],
        None,
    )
    .await;
    assert_eq!(pkgs.status, 200, "body: {}", pkgs.body);
    let pkgs_v: Value = serde_json::from_str(&pkgs.body).unwrap();
    assert_eq!(pkgs_v["kind"], "query_result");
    assert_eq!(pkgs_v["domain"], "system.package.inventory");
    let rows = pkgs_v["rows"].as_array().expect("rows array");
    assert!(
        !rows.is_empty(),
        "expected open* packages in fixture: {pkgs_v}"
    );
    assert!(
        rows.iter().all(|r| r["name"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("open")),
        "expected all rows to match ~ open: {rows:?}"
    );

    // 4. GET /api/v1/s2?c=get%20update -> 200 JSON system.update
    let upd = http_request(srv.addr, "GET", "/api/v1/s2?c=get%20update", &[], None).await;
    assert_eq!(upd.status, 200, "body: {}", upd.body);
    let upd_v: Value = serde_json::from_str(&upd.body).unwrap();
    assert_eq!(upd_v["namespace"], "system.update");
    assert_eq!(upd_v["kind"], "namespace_read");
    assert_eq!(upd_v["node_kind"], "subtree");

    // 5. GET /api/v1/s2?c=update%20plan%20install -> 200 planned_dry_run
    let dry_upd = http_request(
        srv.addr,
        "GET",
        "/api/v1/s2?c=update%20plan%20install",
        &[],
        None,
    )
    .await;
    assert_eq!(dry_upd.status, 200, "body: {}", dry_upd.body);
    let dry_upd_v: Value = serde_json::from_str(&dry_upd.body).unwrap();
    assert_eq!(dry_upd_v["kind"], "namespace_receipt");
    assert_eq!(dry_upd_v["namespace"], "system.update.install");
    assert_eq!(dry_upd_v["dry_run"], true);
    assert_eq!(dry_upd_v["outcome"], "planned_dry_run");

    for (mode, status) in [("plan", 200), ("do", 405)] {
        let cmd = format!("service.inventory where id=Spooler {mode} restart");
        let reply = http_request(srv.addr, "GET", &s2_get_url(&cmd), &[], None).await;
        assert_eq!(reply.status, status, "{}", reply.body);
        if status == 200 {
            let receipt: Value = serde_json::from_str(&reply.body).unwrap();
            assert_eq!(receipt["kind"], "selection_action_receipt");
            assert_eq!(receipt["disposition"], "preview");
        }
    }

    // 6. Strict CSRF safety: live mutations rejected on GET with 405 Method Not Allowed
    let live_reboot = http_request(
        srv.addr,
        "GET",
        "/api/v1/s2?c=power%20do%20reboot",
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
        "/api/v1/s2?c=fleet/all%20power%20do%20reboot",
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
    assert_eq!(preview_v["kind"], "namespace_read");
    assert_eq!(preview_v["node_kind"], "property");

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

    // 9. Verify ablated legacy GET /api/watch/update?take=1 returns 404
    let sse_legacy = http_request(srv.addr, "GET", "/api/watch/update?take=1", &[], None).await;
    assert_eq!(
        sse_legacy.status, 404,
        "expected ablated /api/watch/update to return 404"
    );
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

    // 1. Live `update do install scope=software` is blocked with 403 `locked` while locked
    let locked_run = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &json_ct,
        Some(r#"{"cmd":"update do install scope=software"}"#),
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
        Some(r#"{"cmd":"update do install scope=software","dry_run":true}"#),
    )
    .await;
    assert_eq!(dry_field.status, 200, "body: {}", dry_field.body);
    let dry_v: Value = serde_json::from_str(&dry_field.body).unwrap();
    assert_eq!(dry_v["kind"], "namespace_receipt");
    assert_eq!(dry_v["namespace"], "system.update.install");
    assert_eq!(dry_v["dry_run"], true);
    assert_eq!(dry_v["outcome"], "planned_dry_run");

    // 3. Fleet dry-run command works via POST /api/v1/s2 even while locked
    let fleet_dry = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &json_ct,
        Some(r#"{"cmd":"fleet/all update plan install"}"#),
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
        Some(r#"{"cmd":"system.package.inventory where name ~ open"}"#),
    )
    .await;
    assert_eq!(pkgs.status, 200, "body: {}", pkgs.body);
    let pkgs_v: Value = serde_json::from_str(&pkgs.body).unwrap();
    assert_eq!(pkgs_v["kind"], "query_result");
    assert_eq!(pkgs_v["domain"], "system.package.inventory");

    // 5. Unverified LAN caller is blocked with 403 `policy_denied`
    let lan_before = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"update do install scope=software"}"#),
    )
    .await;
    assert_eq!(lan_before.status, 403, "body: {}", lan_before.body);
    let lan_before_v: Value = serde_json::from_str(&lan_before.body).unwrap();
    assert_eq!(lan_before_v["kind"], "policy_denied");
    assert_eq!(lan_before_v["caller_ring"], "lan");

    // 6. Unlock locally via PUT /api/v1/policy -> localhost live `update do install scope=software` succeeds
    let unlock = http_request(
        srv.addr,
        "PUT",
        "/api/v1/policy",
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
        Some(r#"{"cmd":"update do install scope=software"}"#),
    )
    .await;
    assert_eq!(live_run.status, 200, "body: {}", live_run.body);
    let live_v: Value = serde_json::from_str(&live_run.body).unwrap();
    assert_eq!(live_v["kind"], "namespace_receipt");
    assert_eq!(live_v["namespace"], "system.update.install");
    assert_eq!(live_v["dry_run"], false);

    // 7. Unverified LAN caller is STILL blocked 403 `policy_denied` even when unlocked
    let lan_after = http_request(
        srv.addr,
        "POST",
        "/api/v1/s2",
        &lan_headers,
        Some(r#"{"cmd":"update do install scope=software"}"#),
    )
    .await;
    assert_eq!(lan_after.status, 403, "body: {}", lan_after.body);
    let lan_after_v: Value = serde_json::from_str(&lan_after.body).unwrap();
    assert_eq!(lan_after_v["kind"], "policy_denied");
    assert_eq!(lan_after_v["caller_ring"], "lan");
}

#[test]
fn console_presets_use_operator_grammar() {
    for line in APP_JS.lines().map(str::trim) {
        let cmd = if line.starts_with("{ id:") {
            line.split_once("domain: \"").map(|(_, tail)| tail)
        } else {
            line.strip_prefix('"')
                .filter(|s| s.starts_with("fleet/all "))
        };
        if let Some(tail) = cmd {
            let cmd = tail.split('"').next().unwrap();
            s2_engine::parse_command_str(cmd).unwrap_or_else(|err| panic!("{cmd}: {err}"));
        }
    }
    for tail in INDEX_HTML.split("data-cmd=\"").skip(1) {
        let cmd = tail.split('"').next().unwrap();
        s2_engine::parse_command_str(cmd).unwrap_or_else(|err| panic!("{cmd}: {err}"));
    }
}

#[tokio::test]
async fn media_pass_http_multipart_gate_cannot_fall_back_to_raw_capture() {
    let srv = spawn_fixture_server().await;
    for (locked, parts) in [(false, 1), (true, 0)] {
        let cmd = format!(
            "watch display.capture width=160 gate by session.locked={locked} take 1 within 1s as mjpeg"
        );
        let res = http_request(srv.addr, "GET", &s2_get_url(&cmd), &[], None).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(
            res.headers["content-type"],
            "multipart/x-mixed-replace; boundary=s2-frame"
        );
        assert_eq!(
            parse_multipart_parts(&res.body_bytes, "s2-frame").len(),
            parts
        );
    }
    let cmd =
        "watch playback.samples duck by recording.active=true floor -12db take 2 within 2s as wav";
    let res = http_request(srv.addr, "GET", &s2_get_url(cmd), &[], None).await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert!(res.body_bytes.starts_with(b"RIFF") && res.body_bytes.len() > 44);
}
