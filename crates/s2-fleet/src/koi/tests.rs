mod registration;
use super::*;
use crate::MdnsFleetProvider;
use s2_engine::{FleetProvider, S2Response};
use s2_spec::{CardMode, CardTrust};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    body: String,
    authenticated: bool,
}

struct MockKoiServer {
    url: String,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockKoiServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock koi server");
        let port = listener.local_addr().expect("mock koi addr").port();
        listener
            .set_nonblocking(true)
            .expect("set nonblocking listener");

        let recorded = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let rec_clone = Arc::clone(&recorded);
        let stop_clone = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let req = parse_http_request(&mut stream);
                        if req.method.is_empty() {
                            continue;
                        }
                        let (status, body) = handler(&req);
                        rec_clone.lock().expect("lock recorded").push(req);

                        let reason = match status {
                            200 => "OK",
                            204 => "No Content",
                            404 => "Not Found",
                            _ => "Status",
                        };
                        let raw = if status == 204 {
                            format!("HTTP/1.1 204 {reason}\r\nConnection: close\r\n\r\n")
                                .into_bytes()
                        } else {
                            let mut out = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .into_bytes();
                            out.extend_from_slice(body.as_bytes());
                            out
                        };
                        let _ = stream.write_all(&raw);
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            url: format!("http://127.0.0.1:{port}"),
            recorded,
            stop,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.recorded.lock().expect("lock recorded").clone()
    }
}

impl Drop for MockKoiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn parse_http_request(stream: &mut TcpStream) -> RecordedRequest {
    let mut buf = Vec::new();
    let mut scratch = [0_u8; 1024];
    let mut expected_total = None;
    loop {
        match stream.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&scratch[..n]);
                if expected_total.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let body_start = pos + 4;
                    let headers = String::from_utf8_lossy(&buf[..body_start]);
                    let cl = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    expected_total = Some(body_start + cl);
                }
                if let Some(total) = expected_total
                    && buf.len() >= total
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return RecordedRequest {
            method: String::new(),
            path: String::new(),
            body: String::new(),
            authenticated: false,
        };
    };
    let header_str = String::from_utf8_lossy(&buf[..pos]);
    let request_line = header_str.lines().next().unwrap_or_default();
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let body = String::from_utf8_lossy(&buf[pos + 4..]).into_owned();
    let authenticated = header_str
        .lines()
        .any(|h| h.eq_ignore_ascii_case("authorization: Bearer synthetic-credential"));
    RecordedRequest {
        method,
        path,
        body,
        authenticated,
    }
}

fn sample_card(id: &str, anomalies: u64) -> MachineCard {
    MachineCard {
        id: id.to_owned(),
        address: "127.0.0.1".to_owned(),
        port: 7722,
        os: "windows".to_owned(),
        distro: "Windows 11 Pro".to_owned(),
        arch: "x86_64".to_owned(),
        init: "scm".to_owned(),
        mode: CardMode::Ro,
        cpu_brand: "AMD Ryzen 9 7950X".to_owned(),
        cpu_cores: 16,
        cpu_threads: 32,
        dram_mb: 65_536,
        gpu: "NVIDIA GeForce RTX 4090".to_owned(),
        vram_mb: 24_576,
        storage_gb: 2048,
        storage_buses: vec!["nvme".into()],
        caps: vec!["dxgi_vram".into(), "win32_scm".into()],
        health: if anomalies == 0 {
            CardHealth::Ok
        } else {
            CardHealth::Attention
        },
        anomalies,
        coverage: s2_spec::CoverageState::Available,
        trust: CardTrust::Ambient,
        https_url: String::new(),
    }
}

#[test]
fn canonical_env_precedence_and_disablement() {
    let bridge = |vars: &[(&str, &str)]| {
        KoiBridge::configured(|k| {
            vars.iter()
                .find(|(name, _)| k == *name)
                .map(|(_, v)| OsString::from(v))
        })
    };
    for key in ["KOI_DISABLED", "S2_NO_KOI"] {
        for value in ["1", "TrUe"] {
            assert!(bridge(&[(key, value)]).client().is_none());
        }
    }
    let old = ("S2_KOI_URL", "http://127.0.0.1:1111");
    let new = ("KOI_URL", "http://127.0.0.1:2222");
    assert_eq!(bridge(&[]).url(), Some(DEFAULT_KOI_URL));
    assert_eq!(bridge(&[old]).url(), Some(old.1));
    assert_eq!(bridge(&[old, new]).url(), Some(new.1));
    assert!(
        bridge(&[
            ("KOI_URL", "http://example.invalid:5641"),
            ("KOI_TOKEN_FILE", "file")
        ])
        .client()
        .is_none()
    );
}

#[test]
fn bearer_is_local_private_and_reloaded() {
    use std::fs;
    let server = MockKoiServer::start(|_| (200, "{}".into()));
    let path = crate::test_support::unique_path("token");
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(&path)
        .unwrap()
        .write_all(b"synthetic-credential\n")
        .unwrap();
    let bridge = KoiBridge::configured(|key| match key {
        "KOI_URL" => Some(server.url.clone().into()),
        "KOI_TOKEN_FILE" => Some(path.clone().into_os_string()),
        _ => None,
    });
    assert!(bridge.lan_snapshot().is_some());
    assert!(server.requests()[0].authenticated);
    assert!(!format!("{bridge:?}").contains("synthetic-credential"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let link = path.with_extension("link");
        symlink(&path, &link).unwrap();
        assert!(private_token(&link).is_none());
        fs::remove_file(link).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(private_token(&path).is_some());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
        assert!(private_token(&path).is_none());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(bridge.client().is_none());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::write(&path, "x".repeat(4097)).unwrap();
    assert!(bridge.lan_snapshot().is_none());
    fs::write(&path, "bad\r\nheader").unwrap();
    assert!(bridge.client().is_none());
    fs::remove_file(path).unwrap();
    assert!(bridge.client().is_none());
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn peer_inventory_is_authoritative_even_when_not_callable() {
    let server = MockKoiServer::start(|r| {
        match r.path.as_str(){
        "/v1/status"=>(200,r#"{"version":"2.1","api_version":"v1","revision":5,"counts":{},"attention_count":0,"uptime_ms":1}"#.into()),
        "/v1/peers/s2"=>(200,serde_json::json!({
            "prefix":"s2","local_machine":"desk","suffix":"internal","roster_stale":false,
            "coverage":{"state":"available"},"peers":[
                {"machine_name":"desk","machine_key_id":"a".repeat(64),"fqdn":"s2.desk.internal","is_local":true,
                "https_url":"https://s2.desk.internal","trust_state":"verified","member_callable":false},
                {"machine_name":"node","machine_key_id":"b".repeat(64),"fqdn":"s2.node.internal","is_local":false,
                "https_url":"https://s2.node.internal","trust_state":"verified","member_callable":true,"endpoint_ready":true},
                {"machine_name":"busy","machine_key_id":"c".repeat(64),"fqdn":"s2.busy.internal","is_local":false,
                "https_url":"https://s2.busy.internal","trust_state":"verified","member_callable":false,"endpoint_ready":false}
            ]}).to_string()),
        _=>(404,"{}".into())
    }
    });
    let bridge = KoiBridge::new(Some(server.url.clone()));
    let ctx = bridge.fetch_space_context().unwrap();
    let provider = crate::MdnsFleetProvider::with_config(std::time::Duration::ZERO, Vec::new())
        .with_koi_url(Some(server.url.clone()));
    let before = server.requests().len();
    let plan = s2_engine::FleetProvider::roster(&provider, "node", false).unwrap();
    assert!(plan.cards.is_empty() && plan.failures.is_empty());
    assert_eq!(plan.local_id.as_deref(), Some("desk"));
    assert!(plan.members.contains_key("node") && !plan.members.contains_key("busy"));
    assert_eq!(
        server.requests()[before..]
            .iter()
            .filter(|r| r.path.contains("/peers/s2"))
            .count(),
        1
    );
    let advert = MockKoiServer::start(|_| {
        (
            200,
            serde_json::to_string(&S2Response::Card(sample_card("NoDe", 0))).unwrap(),
        )
    });
    let mixed = MdnsFleetProvider::with_config(Duration::ZERO, vec![advert.url.clone()])
        .with_koi_url(Some(server.url.clone()))
        .roster("all", false)
        .unwrap();
    assert_eq!(mixed.cards.len(), 1);
    assert_eq!(mixed.cards[0].id, "node");
    assert!(mixed.members.contains_key(&mixed.cards[0].id));
    assert_eq!(ctx.verified_identities["node"], "b".repeat(64));
    assert_eq!(ctx.mesh_s2_urls["node"], "https://s2.node.internal");
    assert!(ctx.verified_set.contains("busy") && !ctx.mesh_s2_urls.contains_key("busy"));
    assert!(!ctx.endpoint_readiness["busy"]);
    assert_eq!(bridge.local_member().unwrap().0, "s2.desk.internal");
    assert_eq!(
        crate::member::resolve_name(&bridge, "node").unwrap().1,
        "b".repeat(64)
    );
    for invalid in ["desk", "busy", "missing"] {
        assert!(crate::member::resolve_name(&bridge, invalid).is_err());
    }
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.body.contains("machines") && !r.body.contains("evidence"))
    );
}

#[test]
fn stale_membership_blocks_ambient_card_and_member_dial() {
    let server = MockKoiServer::start(|req| {
        match req.path.as_str() {
        "/v1/status" => (200, r#"{"version":"2.1","api_version":"v1","revision":5,"counts":{},"attention_count":0,"uptime_ms":1}"#.into()),
        "/v1/peers/s2" => (200, serde_json::json!({
            "prefix":"s2","local_machine":"desk","suffix":"internal","roster_stale":true,
            "coverage":{"state":"available"},"peers":[{
                "machine_name":"node","machine_key_id":"b".repeat(64),
                "fqdn":"s2.node.internal","is_local":false,
                "https_url":"https://s2.node.internal","trust_state":"verified","member_callable":true
            }]
        }).to_string()),
        "/api/v1/s2?c=card" => (200,serde_json::to_string(&S2Response::Card(sample_card("node",0))).unwrap()),
        _ => (404,"{}".into()),
    }
    });
    let bridge = KoiBridge::new(Some(server.url.clone()));
    assert!(crate::member::resolve_name(&bridge, "node").is_err());
    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![server.url.clone()])
        .with_koi_url(Some(server.url.clone()));
    let (cards, failures) = provider.discover_for_query("node").unwrap();
    assert!(cards.is_empty());
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].kind, s2_spec::FleetFailureKind::PolicyDenied);
}

#[test]
fn legacy_dial_requires_404_and_rechecks_the_pin() {
    let server = MockKoiServer::start(|r| {
        match r.path.as_str() {
        "/v1/peers/s2" => (404, "{}".into()),
        "/v1/certmesh/https-info" => (200, serde_json::json!({
            "active": true,"machine_name":"desk","suffix":"internal",
            "mesh_routes":[{"prefix":"s2","machine":"node","url":"https://s2.node.internal"}]
        }).to_string()),
        "/v1/query" => (200, serde_json::json!({
            "revision":1,"coverage":{"state":"available"},
            "value":[{"name":"node","machine_key_id":"a".repeat(64),"state":"listed","is_local":false,
                "duties":"","adopted_epoch":1,"adopted_number":1,"web_root_status":"ready"}]
        }).to_string()),
        _ => (403,"{}".into()),
    }
    });
    let bridge = KoiBridge::new(Some(server.url.clone()));
    let target = crate::member::resolve_name(&bridge, "node").unwrap();
    assert_eq!(target, ("s2.node.internal".into(), "a".repeat(64)));
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    let q: Value = serde_json::from_str(&requests[3].body).unwrap();
    assert_eq!(q["query"]["filter"]["value"], target.1);
}

#[test]
fn denied_inventory_does_not_trigger_legacy_queries() {
    let server = MockKoiServer::start(|_| (403, "{}".into()));
    let bridge = KoiBridge::new(Some(server.url.clone()));
    assert!(bridge.local_member().is_none());
    assert!(crate::member::resolve_name(&bridge, "node").is_err());
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn pinned_lookup_filters_before_limiting_and_checks_coverage_and_identity() {
    let server = MockKoiServer::start(|req| {
        let q: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(q["source"], "machines");
        assert_eq!(q["query"]["filter"]["field"], "machine_key_id");
        assert_eq!(q["query"]["filter"]["op"], "eq");
        assert_eq!(q["query"]["take"], 2);
        let key = q["query"]["filter"]["value"].as_str().unwrap();
        let row = serde_json::json!({"name":"node", "machine_key_id":key, "state":"listed","is_local":false,"duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1, "expired":key=="expired"});
        let rows = if key == "duplicate" {
            vec![row.clone(), row]
        } else {
            vec![row]
        };
        let state = if key == "stale" { "stale" } else { "available" };
        (200, serde_json::json!({"value":rows, "revision":1,"coverage":{"state":state,"reason":"test"}}).to_string())
    });
    let bridge = KoiBridge::new(Some(server.url.clone()));
    assert!(bridge.pinned_member("node", "member"));
    assert!(!bridge.pinned_member("wrong", "member"));
    for key in ["stale", "expired", "duplicate"] {
        assert!(!bridge.pinned_member("node", key));
    }
}

#[test]
fn explain_correlates_without_a_space_or_route_listing() {
    let server = MockKoiServer::start(|r| {
        if r.method == "GET" && r.path == "/v1/explain/printing" {
            (200, r#"{"steps":[{"layer":"proxy","upstream":"127.0.0.1:8080","service":"Spooler","status":"failed","detail":"connection refused"},{"upstream":"192.0.2.1:9090"}]}"#.into())
        } else {
            (404, "{}".into())
        }
    });
    let fleet = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(Some(server.url.clone()));
    let engine = s2_engine::S2Engine::isolated_with_fleet(
        Arc::new(s2_engine::FixtureAdapter),
        Arc::new(fleet),
    );
    let result = engine.execute_str("explain printing").unwrap();
    let s2_engine::S2Response::Explain(report) = result else {
        panic!()
    };
    assert!(report.koi_connected);
    assert!(report.verdict.contains("Spooler") && report.verdict.contains("8080"));
    assert!(report.verdict.contains("1067") && !report.verdict.contains("9090"));
    assert_eq!(report.inspect_cmds[0], "s2 service[Spooler]");
    let json = serde_json::to_string(&report).unwrap();
    assert!(json.find("connection refused").unwrap() < json.find("s2.sockets").unwrap());
    assert!(json.contains("s2.services"));
}

#[test]
fn koi_bridge_fetch_space_context_and_explain() {
    let server = MockKoiServer::start(|req| {
        match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/status") => (
            200,
            r#"{"api_version":"v1","counts":{"offers":49,"machines":3},"revision":779,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#
                .to_owned(),
        ),
        ("GET", "/v1/certmesh/https-info") => (
            200,
            r#"{
                "active": true,
                "space_name": "home",
                "suffix": "internal",
                "machine_name": "WORKSTATION-01",
                "routes": [
                    {
                        "prefix": "koi",
                        "fqdn": "koi.workstation-01.internal",
                        "url": "https://koi.workstation-01.internal",
                        "upstream": "127.0.0.1:5641",
                        "source": "builtin",
                        "loopback_only": false
                    },
                    {
                        "prefix": "s2",
                        "fqdn": "s2.workstation-01.internal",
                        "url": "https://s2.workstation-01.internal",
                        "upstream": "127.0.0.1:7722",
                        "source": "api",
                        "loopback_only": false
                    }
                ],
                "mesh_routes": [
                    {
                        "prefix": "koi",
                        "machine": "node-remote",
                        "fqdn": "koi.node-remote.internal",
                        "url": "https://koi.node-remote.internal",
                        "address": "192.0.2.42",
                        "port": 443
                    },
                    {
                        "prefix": "s2",
                        "machine": "gpu-rig-02",
                        "fqdn": "s2.gpu-rig-02.internal",
                        "url": "https://s2.gpu-rig-02.internal",
                        "address": "192.168.1.180",
                        "port": 443
                    }
                ]
            }"#
            .to_owned(),
        ),
        ("POST", "/v1/query") => {
            let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
            match parsed.get("source").and_then(Value::as_str) {
                Some("machines") => (
                    200,
                    r#"{"value":[{"machine_key_id":"workstation-01","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"WORKSTATION-01","is_local":true,"state":"member"},
                        {"machine_key_id":"gpu-rig-02","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"gpu-rig-02","is_local":false,"state":"member"},
                        {"machine_key_id":"node-remote","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"node-remote","is_local":false,"state":"member"}],"revision":1,"coverage":{"state":"available"}}"#
                    .to_owned(),
                ),
                Some("mdns_records") => (
                    200,
                    r#"{"value":[{"record_id":"0","interface":"eth0","host":"node","network_scope":"lan","ttl_secs":60,"instance":"gpu-rig-02","service_type":"_s2._tcp.local","address":"192.168.1.180","port":7722},
                        {"record_id":"1","interface":"eth0","host":"node","network_scope":"lan","ttl_secs":60,"instance":"other-svc","service_type":"_http._tcp.local","address":"192.168.1.99","port":8080}],"revision":1,"coverage":{"state":"available"}}"#
                    .to_owned(),
                ),
                Some("offers") => (
                    200,
                    r#"{"value":[{"offer_id":"0","endpoint_id":"0","owner":"node","stable_id":"0","generation":"v1","address":"127.0.0.1","port":7722,"locality":"loopback","network_scope":"loopback","exposure":"local_only","lifetime":"session","readiness_mode":"reported","readiness_path":"","host":"workstation-01","kind":"_http._tcp","project":"s2","service_name":"s2"},
                        {"offer_id":"1","endpoint_id":"1","owner":"node","stable_id":"1","generation":"v1","address":"127.0.0.1","port":7722,"locality":"loopback","network_scope":"loopback","exposure":"local_only","lifetime":"session","readiness_mode":"reported","readiness_path":"","host":"workstation-01","kind":"_mcp._tcp","project":"s2","service_name":"s2-mcp"},
                        {"offer_id":"2","endpoint_id":"2","owner":"node","stable_id":"2","generation":"v1","address":"127.0.0.1","port":7722,"locality":"loopback","network_scope":"loopback","exposure":"local_only","lifetime":"session","readiness_mode":"reported","readiness_path":"","host":"node-remote","kind":"_http._tcp","project":"koi","service_name":"koi"}],"revision":1,"coverage":{"state":"available"}}"#
                    .to_owned(),
                ),
                _ => (404, r#"{"error":"unknown source"}"#.to_owned()),
            }
        }
        ("GET", p) if p.starts_with("/v1/explain/") => (
            200,
            format!(
                r#"{{"target":"{}","found":true,"verdict":"healthy","steps":[{{"layer":"route","ok":true}}],"next_action":"none"}}"#,
                p.trim_start_matches("/v1/explain/")
            ),
        ),
        _ => (404, r#"{"error":"not found"}"#.to_owned()),
    }
    });

    let bridge = KoiBridge::new(Some(server.url.clone()));
    let ctx = bridge
        .fetch_space_context()
        .expect("fetch_space_context should succeed");

    assert!(ctx.summary.connected);
    assert_eq!(ctx.summary.koi_url, server.url);
    assert_eq!(ctx.summary.koi_version, "0.1.0-dev.0");
    assert_eq!(ctx.summary.space_name, "home");
    assert_eq!(ctx.summary.suffix, "internal");
    assert_eq!(ctx.summary.machine_name, "workstation-01");
    assert_eq!(
        ctx.summary.s2_https_url.as_deref(),
        Some("https://s2.workstation-01.internal")
    );
    assert_eq!(ctx.summary.local_routes.len(), 2);
    assert_eq!(ctx.summary.local_offers_count, 2);

    assert_eq!(ctx.verified_set.len(), 3);
    assert!(ctx.verified_set.contains("workstation-01"));
    assert!(ctx.verified_set.contains("gpu-rig-02"));
    assert!(ctx.verified_set.contains("node-remote"));
    assert_eq!(ctx.summary.verified_machines.len(), 3);

    // `WORKSTATION-01` has local S² route & `gpu-rig-02` advertises `_s2._tcp`,
    // leaving only `node-remote` as uninstrumented.
    assert_eq!(
        ctx.summary.uninstrumented_machines,
        vec![KoiPeerStub {
            name: "node-remote".to_owned(),
            address: "192.0.2.42".to_owned(),
            koi_url: "https://koi.node-remote.internal".to_owned(),
        }]
    );

    assert_eq!(
        ctx.mesh_s2_urls.get("workstation-01").map(String::as_str),
        Some("https://s2.workstation-01.internal")
    );
    assert_eq!(
        ctx.mesh_s2_urls.get("gpu-rig-02").map(String::as_str),
        Some("https://s2.gpu-rig-02.internal")
    );

    let explain = bridge
        .explain("s2 web/status")
        .expect("explain should return JSON");
    assert_eq!(explain.get("found").and_then(Value::as_bool), Some(true));
    assert_eq!(
        explain.get("target").and_then(Value::as_str),
        Some("s2%20web%2Fstatus")
    );
}

#[test]
fn fleet_provider_enriches_verified_vs_ambient_and_falls_back_when_koi_unreachable() {
    let verified_peer_card = sample_card("GPU-Rig-02", 0);
    let ambient_peer_card = sample_card("rogue-laptop", 0);

    let peer1_card = verified_peer_card.clone();
    let peer1_server = MockKoiServer::start(move |req| {
        if req.method == "GET" && req.path == "/api/v1/s2?c=card" {
            (
                200,
                serde_json::to_string(&S2Response::Card(peer1_card.clone())).unwrap(),
            )
        } else {
            (404, r#"{"error":"not found"}"#.to_owned())
        }
    });

    let peer2_card = ambient_peer_card.clone();
    let peer2_server = MockKoiServer::start(move |req| {
        if req.method == "GET" && req.path == "/api/v1/s2?c=card" {
            (
                200,
                serde_json::to_string(&S2Response::Card(peer2_card.clone())).unwrap(),
            )
        } else {
            (404, r#"{"error":"not found"}"#.to_owned())
        }
    });

    let koi_server = MockKoiServer::start(|req| {
        match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#.to_owned()),
        ("GET", "/v1/certmesh/https-info") => (
            200,
            r#"{
                "active": true,
                "space_name": "lab",
                "suffix": "internal",
                "machine_name": "workstation",
                "routes": [],
                "mesh_routes": [
                    {
                        "prefix": "s2",
                        "machine": "gpu-rig-02",
                        "fqdn": "s2.gpu-rig-02.internal",
                        "url": "https://s2.gpu-rig-02.internal",
                        "address": "192.168.1.180",
                        "port": 443
                    }
                ]
            }"#
            .to_owned(),
        ),
        ("POST", "/v1/query") => {
            let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
            match parsed.get("source").and_then(Value::as_str) {
                Some("machines") => (
                    200,
                    r#"{"value":[{"machine_key_id":"gpu-rig-02","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"GPU-Rig-02","is_local":false,"state":"member"}],"revision":1,"coverage":{"state":"available"}}"#
                        .to_owned(),
                ),
                _ => (200, r#"{"value":[],"revision":1,"coverage":{"state":"available"}}"#.to_owned()),
            }
        }
        ("GET", "/v1/explain/s2") => (
            200,
            r#"{"target":"s2","found":true,"verdict":"ok","steps":[]}"#.to_owned(),
        ),
        _ => (404, r#"{"error":"not found"}"#.to_owned()),
    }
    });

    let provider = MdnsFleetProvider::with_config(
        Duration::ZERO,
        vec![peer1_server.url.clone(), peer2_server.url.clone()],
    )
    .with_koi_url(Some(koi_server.url.clone()));

    let cards = provider
        .discover_cards()
        .expect("discover_cards with Koi should succeed");
    let gpu_rig = cards
        .iter()
        .find(|c| c.id == "GPU-Rig-02")
        .expect("verified peer present");
    let rogue = cards
        .iter()
        .find(|c| c.id == "rogue-laptop")
        .expect("ambient peer present");

    assert_eq!(gpu_rig.trust, CardTrust::Verified);
    assert_eq!(gpu_rig.https_url, "https://s2.gpu-rig-02.internal");
    assert_eq!(rogue.trust, CardTrust::Ambient);
    assert!(rogue.https_url.is_empty());

    let summary = provider
        .koi_space_summary()
        .expect("koi_space_summary should be Some");
    assert!(summary.connected);
    assert_eq!(summary.space_name, "lab");
    assert!(provider.koi_explain("s2").is_some());

    // Graceful fallback when Koi is unreachable (works alone).
    let offline_provider =
        MdnsFleetProvider::with_config(Duration::ZERO, vec![peer1_server.url.clone()])
            .with_koi_url(Some("http://127.0.0.1:1".to_owned()));

    let fallback_cards = offline_provider
        .discover_cards()
        .expect("discover_cards must succeed when Koi is unreachable");
    let peer = fallback_cards
        .iter()
        .find(|c| c.id == "GPU-Rig-02")
        .expect("peer discovered without Koi");
    assert_eq!(peer.trust, CardTrust::Ambient);
    assert!(peer.https_url.is_empty());
    assert!(offline_provider.koi_space_summary().is_none());
    assert!(offline_provider.koi_explain("s2").is_none());
}

#[test]
fn koi_bridge_rejects_expired_revoked_machines_and_expired_evidence() {
    let server = MockKoiServer::start(|req| {
        match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#.to_owned()),
        ("GET", "/v1/certmesh/https-info") => (
            200,
            r#"{
                "active": true,
                "space_name": "lab",
                "suffix": "internal",
                "machine_name": "ctrl-01",
                "routes": [],
                "mesh_routes": [
                    {
                        "prefix": "s2",
                        "machine": "fresh-node",
                        "url": "https://s2.fresh-node.internal",
                        "address": "192.168.1.10"
                    },
                    {
                        "prefix": "s2",
                        "machine": "revoked-node",
                        "url": "https://s2.revoked-node.internal",
                        "address": "192.168.1.11"
                    },
                    {
                        "prefix": "s2",
                        "machine": "expired-cert-node",
                        "url": "https://s2.expired-cert-node.internal",
                        "address": "192.168.1.12"
                    },
                    {
                        "prefix": "s2",
                        "machine": "expired-route-node",
                        "url": "https://s2.expired-route-node.internal",
                        "address": "192.168.1.13",
                        "expires_at": "2025-01-01T00:00:00Z"
                    }
                ]
            }"#
            .to_owned(),
        ),
        ("POST", "/v1/query") => {
            let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
            match parsed.get("source").and_then(Value::as_str) {
                Some("machines") => (
                    200,
                    r#"{"value":[{"machine_key_id":"mk_fresh","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"fresh-node","is_local":false,"state":"member","expires_at":"2030-01-01T00:00:00Z"},
                        {"machine_key_id":"mk_revoked","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"revoked-node","is_local":false,"state":"revoked"},
                        {"machine_key_id":"mk_exp","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"expired-cert-node","is_local":false,"state":"member","expires_at":"2024-06-01T00:00:00Z"},
                        {"machine_key_id":"mk_exproute","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"expired-route-node","is_local":false,"state":"member"}],"revision":1,"coverage":{"state":"available"}}"#
                    .to_owned(),
                ),
                Some("evidence") => (
                    200,
                    r#"{"value":[{"evidence_id":"0","subject_id":"endpoint","detail":"","network_scope":"loopback","generation":"fresh-node:7722","observer":"s2.endpoint","kind":"http","ok":true,"observed_at_ms":1760000000000,"expires_at_ms":1800000000000},
                        {"evidence_id":"1","subject_id":"endpoint","detail":"","network_scope":"loopback","generation":"expired-ev-node:7722","observer":"s2.endpoint","kind":"http","ok":true,"observed_at_ms":1700000000000,"expires_at_ms":1750000000000}],"revision":1,"coverage":{"state":"available"}}"#
                    .to_owned(),
                ),
                _ => (200, r#"{"value":[],"revision":1,"coverage":{"state":"available"}}"#.to_owned()),
            }
        }
        _ => (404, r#"{"error":"not found"}"#.to_owned()),
    }
    });

    let bridge = KoiBridge::new(Some(server.url.clone()));
    // Deterministic clock: 2026-06-01T00:00:00Z (~1_780_272_000_000 ms)
    let now_ms = 1_780_272_000_000_u64;
    let ctx = bridge
        .fetch_space_context_at(now_ms)
        .expect("space context should resolve");

    assert!(ctx.verified_set.contains("fresh-node"));
    assert_eq!(
        ctx.verified_identities
            .get("fresh-node")
            .map(String::as_str),
        Some("mk_fresh")
    );
    assert_eq!(
        ctx.mesh_s2_urls.get("fresh-node").map(String::as_str),
        Some("https://s2.fresh-node.internal")
    );
    assert_eq!(ctx.endpoint_readiness.get("fresh-node"), Some(&true));

    // Expired evidence must not be reported as live endpoint readiness.
    assert_eq!(ctx.endpoint_readiness.get("expired-ev-node"), None);

    // Revoked / expired cert / expired route must NEVER be verified or retain https_url.
    for bad in ["revoked-node", "expired-cert-node", "expired-route-node"] {
        assert!(
            !ctx.verified_set.contains(bad),
            "`{bad}` must not be in verified_set"
        );
        assert!(
            ctx.expired_or_revoked_set.contains(bad),
            "`{bad}` must be recorded in expired_or_revoked_set"
        );
        assert!(
            !ctx.mesh_s2_urls.contains_key(bad),
            "`{bad}` must not retain an https_url"
        );
    }

    // Verify PeerSignals separates all signals cleanly.
    let mut fresh_card = sample_card("fresh-node", 1);
    fresh_card.address = "192.168.1.10".to_owned();
    fresh_card.port = 7722;
    fresh_card.trust = CardTrust::Verified;
    fresh_card.https_url = "https://s2.fresh-node.internal".to_owned();

    let fresh_signals = PeerSignals::from_card_and_koi(&fresh_card, Some(&ctx));
    assert_eq!(fresh_signals.discovered_address, "192.168.1.10:7722");
    assert_eq!(fresh_signals.verified_identity.as_deref(), Some("mk_fresh"));
    assert_eq!(
        fresh_signals.https_url.as_deref(),
        Some("https://s2.fresh-node.internal")
    );
    assert_eq!(fresh_signals.endpoint_ready, Some(true));
    assert_eq!(fresh_signals.host_health, CardHealth::Attention);
    assert_eq!(fresh_signals.coverage, CoverageState::Available);
    assert!(!fresh_signals.trust_expired);
    assert_eq!(fresh_signals.assurance, TransportAssurance::KoiVerified);

    let mut revoked_card = sample_card("revoked-node", 0);
    revoked_card.address = "192.168.1.11".to_owned();
    revoked_card.port = 7722;
    revoked_card.trust = CardTrust::Verified;
    revoked_card.https_url = "https://s2.revoked-node.internal".to_owned();

    let revoked_signals = PeerSignals::from_card_and_koi(&revoked_card, Some(&ctx));
    assert!(revoked_signals.trust_expired);
    assert_eq!(revoked_signals.verified_identity, None);
    assert_eq!(revoked_signals.https_url, None);
    assert_eq!(revoked_signals.assurance, TransportAssurance::Unavailable);
}

#[test]
fn verified_alias_wins_only_at_same_endpoint() {
    let mut peer = sample_card("ambient-peer", 0);
    peer.address = "192.0.2.137".into();
    peer.trust = s2_spec::CardTrust::Ambient;
    let mut trusted = peer.clone();
    trusted.id = "workstation-01".into();
    trusted.trust = s2_spec::CardTrust::Verified;
    trusted.https_url = "https://s2.workstation-01.internal".into();
    let mut cards = BTreeMap::from([
        (peer.id.clone(), peer),
        (trusted.id.clone(), trusted.clone()),
    ]);
    crate::fanout::reconcile_cards(&mut cards);
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[&trusted.id].https_url, trusted.https_url);
}
