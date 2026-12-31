use super::*;

#[test]
fn same_instance_rename_replaces_both_offers_and_evidence_without_churn() {
    let renamed = Arc::new(AtomicBool::new(false));
    let state = renamed.clone();
    let server = MockKoiServer::start(move |req| {
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (200, r#"{"version":"2.3","api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"instance_id":"same"}"#.into()),
            ("GET", "/v1/certmesh/https-info") => (200, serde_json::json!({
                "active":false,
                "machine_name": if state.load(Ordering::SeqCst) { "new-name" } else { "" }
            }).to_string()),
            ("PUT", "/v1/offers") | ("POST", "/v1/evidence/readiness/batch") => (200, r#"{"revision":1}"#.into()),
            _ => (404,"{}".into()),
        }
    });
    let card = sample_card("old-name", 0);
    let mut reg = KoiRegistrar::register(Some(&server.url), &card, 7722, 17722).unwrap();
    assert!(!reg.refresh_projection().unwrap());
    renamed.store(true, Ordering::SeqCst);
    let offset = server.requests().len();
    assert!(reg.refresh_projection().unwrap());
    assert!(!reg.refresh_projection().unwrap());
    assert!(!reg.refresh(&card, None).unwrap());
    let calls = server.requests();
    let changes: Vec<_> = calls[offset..]
        .iter()
        .filter(|r| r.method != "GET")
        .collect();
    assert_eq!(changes.len(), 3);
    let offers: Value = serde_json::from_str(&changes[0].body).unwrap();
    let pair = offers["offers"].as_array().unwrap();
    assert_eq!(pair.len(), 2);
    for offer in pair {
        assert_eq!(offer["host"], "new-name");
        assert_eq!(offer["generation"], "new-name:7722");
    }
    for (req, count) in changes[1..].iter().zip([2, 3]) {
        assert!(!req.body.contains("old-name"));
        let reports: Vec<Value> = serde_json::from_str(&req.body).unwrap();
        assert_eq!(reports.len(), count);
        assert!(reports.iter().all(|r| r["generation"] == "new-name:7722"));
    }
    renamed.store(false, Ordering::SeqCst);
    assert!(reg.refresh(&sample_card("card-only", 0), None).unwrap());
    assert!(!reg.refresh_projection().unwrap());
}

#[test]
fn koi_republishes_both_offers_on_restart_and_retries_interrupted_replacements() {
    use std::sync::atomic::AtomicUsize;
    let epoch = Arc::new(AtomicUsize::new(1));
    let current = epoch.clone();
    let server = MockKoiServer::start(move |req| {
        let id = current.load(Ordering::SeqCst);
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/status") => (
                200,
                serde_json::json!({"version":"2.1","api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"instance_id":id.to_string()}).to_string(),
            ),
            ("GET", "/v1/certmesh/https-info") if id == 1 => (
                200,
                r#"{"active":false,"machine_name":null,"space_name":null,"suffix":null}"#
                    .into(),
            ),
            ("GET", "/v1/certmesh/https-info") => (
                200,
                serde_json::json!({"active":true,"routes":[{
                    "prefix":"s2","url":"https://s2.node.lab.internal",
                    "upstream":if id==6 {"127.0.0.1:7722"} else {"127.0.0.1:17722"}
                }]})
                .to_string(),
            ),
            ("PUT", "/v1/offers") if id == 2 => (503, "{}".into()),
            ("PUT", "/v1/offers") if id == 3 => {
                current.store(4, Ordering::SeqCst);
                (200, r#"{"revision":1}"#.into())
            }
            ("PUT", "/v1/offers") | ("POST", "/v1/evidence/readiness/batch") => (200, r#"{"revision":1}"#.into()),
            _ => (404, "{}".into()),
        }
    });
    let bridge = KoiBridge::new(Some(server.url.clone()));
    assert!(KoiRegistrar::pending(bridge.clone(), 7722, 7722).is_none());
    assert!(KoiRegistrar::pending(KoiBridge::disabled(), 7722, 17722).is_none());
    let mut reg = KoiRegistrar::pending(bridge, 7722, 17722).unwrap();
    let card = sample_card("node", 0);
    assert!(reg.refresh(&card, Some("1")).unwrap());
    assert!(!reg.refresh(&card, None).unwrap());
    epoch.store(2, Ordering::SeqCst);
    assert!(reg.refresh(&card, Some("1")).is_err());
    assert!(reg.refresh(&card, Some("2")).is_err());
    assert!(reg.published_instance.is_none());
    epoch.store(3, Ordering::SeqCst);
    assert!(reg.refresh(&card, None).is_err());
    assert!(reg.published_instance.is_none());
    assert!(reg.refresh(&card, Some("4")).unwrap());
    // Same-daemon reconnect reconciles too. Routine heartbeats only refresh evidence.
    assert!(reg.refresh(&card, Some("4")).unwrap());
    assert!(!reg.refresh(&card, None).unwrap());
    epoch.store(5, Ordering::SeqCst);
    assert!(reg.refresh(&card, None).unwrap());
    assert_eq!(reg.s2_https_url(), Some("https://s2.node.lab.internal"));
    let before = server.requests();
    assert_eq!(before.iter().filter(|r| r.path == "/v1/routes").count(), 0);
    let puts: Vec<_> = before.iter().filter(|r| r.path == "/v1/offers").collect();
    assert_eq!(puts.len(), 6);
    for (i, req) in puts.iter().enumerate() {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["owner"], "s2");
        assert_eq!(body["offers"].as_array().unwrap().len(), 2);
        for (index, stable_id) in ["s2-web", "s2-mcp"].iter().enumerate() {
            let row = &body["offers"][index];
            assert_eq!(row["stable_id"], *stable_id);
            assert_eq!(row["port"], 17722);
            // Offer traffic uses the restricted proxy. The generation identifies the operator listener.
            assert_eq!(row["generation"], "node:7722");
            assert_eq!(row["lifetime"], "lease");
            assert_eq!(row["lease_ttl_ms"], KOI_READINESS_TTL_MS);
            assert_eq!(
                row["exposure"],
                if i == 0 { "local_only" } else { "mesh_https" }
            );
        }
    }
    let batches: Vec<Vec<Value>> = before
        .iter()
        .filter(|r| r.path == "/v1/evidence/readiness/batch")
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect();
    assert_eq!(batches.len(), 6);
    for set in batches {
        assert_eq!(set.len(), 3);
        assert_eq!(set[0]["endpoint_id"], "ep:s2:s2-web:127.0.0.1:17722");
        assert_eq!(set[1]["endpoint_id"], "ep:s2:s2-mcp:127.0.0.1:17722");
        assert_eq!(set[2]["observer"], "s2.doctor");
    }
    epoch.store(6, Ordering::SeqCst);
    assert!(reg.refresh(&card, Some("6")).is_err());
    reg.shutdown();
    assert!(!reg.refresh(&card, None).unwrap());
    assert!(
        server.requests()[before.len()..]
            .iter()
            .all(|r| r.method == "GET")
    );
}

#[test]
fn koi_registrar_register_update_health_and_shutdown_lifecycle() {
    let server = MockKoiServer::start(|req| {
        match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0","instance_id":"running"}"#.to_owned()),
        ("GET", "/v1/certmesh/https-info") => (
            200,
            r#"{
                "active": true,
                "space_name": "home",
                "suffix": "internal",
                "machine_name": "WORKSTATION-01",
                "routes": [
                    {
                        "prefix": "s2",
                        "fqdn": "s2.workstation-01.internal",
                        "url": "https://s2.workstation-01.internal",
                        "upstream": "127.0.0.1:17722",
                        "source": "api",
                        "loopback_only": false
                    }
                ],
                "mesh_routes": []
            }"#
            .to_owned(),
        ),
        ("PUT", "/v1/offers") => (200, r#"{"revision":1}"#.to_owned()),
        ("POST", "/v1/evidence/readiness") => (200, r#"{"revision":1}"#.to_owned()),
        _ => (404, r#"{"error":"not found"}"#.to_owned()),
    }
    });

    let healthy_card = sample_card("WORKSTATION-01", 0);
    let mut registrar = KoiRegistrar::register(Some(&server.url), &healthy_card, 7722, 17722)
        .expect("registrar should connect to mock Koi");

    assert_eq!(registrar.space_name(), "home");
    assert_eq!(
        registrar.s2_https_url(),
        Some("https://s2.workstation-01.internal")
    );

    let attention_card = sample_card("WORKSTATION-01", 2);
    registrar.update_health(&attention_card);

    // Explicit shutdown + subsequent Drop must only clean up once.
    registrar.shutdown();
    drop(registrar);

    let reqs = server.requests();
    assert!(reqs.iter().all(|r| !r.path.starts_with("/v1/routes")));

    let put_offers: Vec<&RecordedRequest> = reqs
        .iter()
        .filter(|r| r.method == "PUT" && r.path == "/v1/offers")
        .collect();
    assert_eq!(
        put_offers.len(),
        2,
        "expected initial offers registration and shutdown clear"
    );
    let initial_offers: Value = serde_json::from_str(&put_offers[0].body).unwrap();
    assert_eq!(initial_offers["owner"], "s2");
    let offers_arr = initial_offers["offers"].as_array().unwrap();
    assert_eq!(offers_arr.len(), 2);
    assert_eq!(offers_arr[0]["stable_id"], "s2-web");
    assert_eq!(offers_arr[0]["kind"], "_http._tcp");
    assert_eq!(offers_arr[0]["generation"], "workstation-01:7722");
    assert_eq!(offers_arr[0]["exposure"], "mesh_https");
    assert_eq!(offers_arr[0]["readiness"]["mode"], "reported");
    assert_eq!(offers_arr[1]["stable_id"], "s2-mcp");
    assert_eq!(offers_arr[1]["kind"], "_mcp._tcp");

    let cleared_offers: Value = serde_json::from_str(&put_offers[1].body).unwrap();
    assert_eq!(cleared_offers["owner"], "s2");
    assert_eq!(cleared_offers["offers"].as_array().unwrap().len(), 0);

    let readiness_reqs: Vec<&RecordedRequest> = reqs
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/v1/evidence/readiness")
        .collect();
    // register -> (s2.endpoint ok=true, s2.doctor ok=true)
    // update_health(attention_card) -> (s2.endpoint ok=true, s2.doctor ok=false)
    // shutdown -> (s2.endpoint ok=false)
    assert_eq!(
        reqs.iter()
            .filter(|r| r.path == "/v1/evidence/readiness/batch")
            .count(),
        3
    );
    assert_eq!(readiness_reqs.len(), 8);

    let parsed_evs: Vec<Value> = readiness_reqs
        .iter()
        .map(|r| serde_json::from_str::<Value>(&r.body).unwrap())
        .filter(|r| !r["endpoint_id"].as_str().unwrap().contains(":s2-mcp:"))
        .collect();

    // 1. Register: endpoint ready + doctor ok
    assert_eq!(parsed_evs[0]["endpoint_id"], "ep:s2:s2-web:127.0.0.1:17722");
    assert_eq!(parsed_evs[0]["generation"], "workstation-01:7722");
    assert_eq!(parsed_evs[0]["observer"], "s2.endpoint");
    assert_eq!(parsed_evs[0]["kind"], "http");
    assert_eq!(parsed_evs[0]["ok"], true);
    assert_eq!(parsed_evs[0]["ttl_ms"], 90_000);

    assert_eq!(parsed_evs[1]["observer"], "s2.doctor");
    assert_eq!(parsed_evs[1]["kind"], "doctor");
    assert_eq!(parsed_evs[1]["ok"], true);
    assert!(
        parsed_evs[1]["detail"]
            .as_str()
            .unwrap()
            .contains("coverage=available")
    );

    // 2. Attention card (2 anomalies): endpoint stays READY, doctor reports ok=false!
    assert_eq!(parsed_evs[2]["observer"], "s2.endpoint");
    assert_eq!(parsed_evs[2]["kind"], "http");
    assert_eq!(parsed_evs[2]["ok"], true);

    assert_eq!(parsed_evs[3]["observer"], "s2.doctor");
    assert_eq!(parsed_evs[3]["kind"], "doctor");
    assert_eq!(parsed_evs[3]["ok"], false);
    let attention_detail = parsed_evs[3]["detail"].as_str().unwrap();
    assert!(
        attention_detail.contains("attention"),
        "got: {attention_detail}"
    );
    assert!(
        attention_detail.contains("coverage=available"),
        "got: {attention_detail}"
    );

    // 3. Shutdown: endpoint marked unavailable exactly once.
    assert_eq!(parsed_evs[4]["observer"], "s2.endpoint");
    assert_eq!(parsed_evs[4]["kind"], "http");
    assert_eq!(parsed_evs[4]["ok"], false);

    // Silent None when Koi is unreachable.
    assert!(
        KoiRegistrar::register(Some("http://127.0.0.1:1"), &healthy_card, 7722, 17722).is_none()
    );
}

#[test]
fn koi_registrar_decouples_endpoint_readiness_from_attention_and_indeterminate_health() {
    let server = MockKoiServer::start(|req| {
        match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/status") => (200, r#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#.to_owned()),
        ("GET", "/v1/certmesh/https-info") => (200, r#"{"active":false}"#.to_owned()),
        ("PUT", "/v1/offers") => (200, r#"{"revision":1}"#.to_owned()),
        ("POST", "/v1/evidence/readiness") => (200, r#"{"revision":1}"#.to_owned()),
        _ => (404, r#"{"error":"not found"}"#.to_owned()),
    }
    });

    let mut attention_card = sample_card("workstation-01", 1);
    attention_card.health = CardHealth::Attention;
    attention_card.coverage = CoverageState::Available;

    let mut registrar = KoiRegistrar::register(Some(&server.url), &attention_card, 7722, 17722)
        .expect("registrar should connect");

    // Indeterminate host health (e.g., partial observation coverage) still keeps endpoint ready.
    let mut indeterminate_card = sample_card("workstation-01", 0);
    indeterminate_card.health = CardHealth::Indeterminate;
    indeterminate_card.coverage = CoverageState::Partial;
    registrar.update_health(&indeterminate_card);

    // Explicit listener error can mark the endpoint unready independently.
    registrar.update_endpoint_readiness(false, "listener error: bind reset");

    registrar.shutdown();

    let readiness_evs: Vec<Value> = server
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/v1/evidence/readiness")
        .map(|r| serde_json::from_str::<Value>(&r.body).unwrap())
        .filter(|r| !r["endpoint_id"].as_str().unwrap().contains(":s2-mcp:"))
        .collect();

    // Expected sequence:
    // [0] register -> s2.endpoint ok=true
    // [1] register -> s2.doctor ok=false (attention)
    // [2] update_health(indeterminate) -> s2.endpoint ok=true
    // [3] update_health(indeterminate) -> s2.doctor ok=false (indeterminate, coverage=partial)
    // [4] update_endpoint_readiness(false) -> s2.endpoint ok=false (listener error)
    // [5] shutdown -> s2.endpoint ok=false
    assert_eq!(readiness_evs.len(), 6);

    assert_eq!(readiness_evs[0]["observer"], "s2.endpoint");
    assert_eq!(readiness_evs[0]["ok"], true);

    assert_eq!(readiness_evs[1]["observer"], "s2.doctor");
    assert_eq!(readiness_evs[1]["ok"], false);
    assert!(
        readiness_evs[1]["detail"]
            .as_str()
            .unwrap()
            .contains("attention")
    );

    assert_eq!(readiness_evs[2]["observer"], "s2.endpoint");
    assert_eq!(readiness_evs[2]["ok"], true);

    assert_eq!(readiness_evs[3]["observer"], "s2.doctor");
    assert_eq!(readiness_evs[3]["ok"], false);
    let indet_detail = readiness_evs[3]["detail"].as_str().unwrap();
    assert!(
        indet_detail.contains("indeterminate"),
        "got: {indet_detail}"
    );
    assert!(
        indet_detail.contains("coverage=partial"),
        "got: {indet_detail}"
    );

    assert_eq!(readiness_evs[4]["observer"], "s2.endpoint");
    assert_eq!(readiness_evs[4]["ok"], false);
    assert!(
        readiness_evs[4]["detail"]
            .as_str()
            .unwrap()
            .contains("listener error")
    );

    assert_eq!(readiness_evs[5]["observer"], "s2.endpoint");
    assert_eq!(readiness_evs[5]["ok"], false);
}

#[test]
fn hostname_hint_has_no_value_and_requires_local_management_origin() {
    use s2_engine::MachineChange;
    for status in [202, 403, 404] {
        let server = MockKoiServer::start(move |_| (status, String::new()));
        let bridge = KoiBridge::new(Some(server.url.clone()));
        bridge.invalidate_local(MachineChange::Policy);
        bridge.invalidate_local(MachineChange::Inventory);
        KoiBridge::new(Some(format!("{}/proxy", server.url)))
            .invalidate_local(MachineChange::Hostname);
        assert!(server.requests().is_empty());
        bridge.invalidate_local(MachineChange::Hostname);
        let calls = server.requests();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, "POST");
        assert_eq!(calls[0].path, "/v1/machine/invalidate");
        assert_eq!(calls[0].body, r#"{"kind":"hostname"}"#);
    }
}
