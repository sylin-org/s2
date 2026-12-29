use super::*;
#[test]
fn s2_04_structured_wire_query_transport_and_failure_classification() {
    let server = CountingHttpServer::start(|req| {
        if !req.starts_with("POST /api/v1/s2 ") {
            return (404, b"{}".to_vec());
        }
        let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        let parsed: serde_json::Value =
            serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        let version = parsed.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        let domain = parsed
            .get("resource")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        assert_eq!(version, 2);
        assert!(parsed.get("domain").is_none());
        if domain == "system.device.inventory" {
            return (
                426,
                serde_json::json!({
                    "kind": "unsupported_version",
                    "error": format!("unsupported wire query protocol version {version}"),
                    "hint": "unsupported version"
                })
                .to_string()
                .into_bytes(),
            );
        }

        match domain {
            "system.service.inventory" => (
                200,
                serde_json::to_vec(&S2Response::QueryResult {
                    domain: "system.compute.memory.inventory".into(),
                    archetype: "Pool & Claims".into(),
                    count: 0,
                    total_unfiltered: 2,
                    rows: Vec::new(),
                    details: false,
                    evidence: None,
                    applied_wire_query: Default::default(),
                })
                .unwrap(),
            ),
            "system.compute.memory.inventory" => (
                200,
                serde_json::to_vec(&S2Response::QueryResult {
                    domain: "system.compute.memory.inventory".into(),
                    archetype: "Pool & Claims".into(),
                    count: 1,
                    total_unfiltered: 1,
                    rows: vec![serde_json::json!({"id": "vram-0", "medium": "vram"})],
                    details: false,
                    evidence: None,
                    applied_wire_query: Default::default(),
                })
                .unwrap(),
            ),
            "system.process.inventory" => (
                403,
                serde_json::json!({
                    "kind": "system.process.inventory",
                    "error": "caller in lan ring is not permitted"
                })
                .to_string()
                .into_bytes(),
            ),
            "system.network.socket.inventory" => (
                501,
                serde_json::json!({
                    "kind": "capability_unavailable",
                    "error": "display capture unavailable"
                })
                .to_string()
                .into_bytes(),
            ),
            "system.metric.inventory" => (
                400,
                serde_json::json!({
                    "kind": "query",
                    "error": "unknown field bogus"
                })
                .to_string()
                .into_bytes(),
            ),
            "system.peer.inventory" => (200, b"{not valid json".to_vec()),
            _ => (404, b"{}".to_vec()),
        }
    });

    let mut peer = sample_card("wire-peer", 0);
    peer.address = "127.0.0.1".into();
    peer.port = u64::from(server.port);
    peer.trust = CardTrust::Ambient;

    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(None)
        .with_exec_timeouts(Duration::from_secs(3), Duration::from_millis(150));
    assert!(provider.supports_wire_query());

    // 1. Valid version 2 query -> Ok(QueryResult)
    let ok_req = ResourceWireQuery::new(
        ResourcePath::COMPUTE_MEMORY_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let ok_resp = provider
        .remote_wire_query(&peer, &ok_req)
        .expect("v2 wire query should succeed");
    assert!(matches!(ok_resp, S2Response::QueryResult { count: 1, .. }));

    // 2. Successful empty result (`rows: []`) -> Ok(QueryResult { rows: [] }), NEVER a failure!
    let empty_req = ResourceWireQuery::new(
        ResourcePath::SERVICE_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let empty_resp = provider
        .remote_wire_query(&peer, &empty_req)
        .expect("empty QueryResult must succeed, never fail");
    assert!(matches!(
        empty_resp,
        S2Response::QueryResult { rows, count: 0, .. } if rows.is_empty()
    ));

    // 3. Peer rejects the current version -> HTTP 426 -> FleetFailureKind::UnsupportedVersion
    let bad_ver = ResourceWireQuery::new(
        ResourcePath::DEVICE_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let (kind, _) = provider
        .remote_wire_query(&peer, &bad_ver)
        .expect_err("version rejection must be classified");
    assert_eq!(kind, FleetFailureKind::UnsupportedVersion);

    // 4. HTTP 403 -> FleetFailureKind::PolicyDenied
    let denied_req = ResourceWireQuery::new(
        ResourcePath::PROCESS_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let (kind, _) = provider
        .remote_wire_query(&peer, &denied_req)
        .expect_err("403 must fail");
    assert_eq!(kind, FleetFailureKind::PolicyDenied);

    // 5. HTTP 501 -> FleetFailureKind::CapabilityUnavailable
    let cap_req = ResourceWireQuery::new(
        ResourcePath::NETWORK_SOCKET_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let (kind, _) = provider
        .remote_wire_query(&peer, &cap_req)
        .expect_err("501 must fail");
    assert_eq!(kind, FleetFailureKind::CapabilityUnavailable);

    // 6. HTTP 400 -> FleetFailureKind::QueryError
    let q_req = ResourceWireQuery::new(
        ResourcePath::METRIC_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let (kind, _) = provider
        .remote_wire_query(&peer, &q_req)
        .expect_err("400 must fail");
    assert_eq!(kind, FleetFailureKind::QueryError);

    // 7. Malformed JSON -> FleetFailureKind::InvalidResponse
    let bad_json_req = ResourceWireQuery::new(
        ResourcePath::PEER_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let (kind, _) = provider
        .remote_wire_query(&peer, &bad_json_req)
        .expect_err("malformed json must fail");
    assert_eq!(kind, FleetFailureKind::InvalidResponse);

    // 8. Timeout against stalled local TCP listener -> FleetFailureKind::Timeout
    let stall_listener = TcpListener::bind("127.0.0.1:0").expect("bind stall listener");
    let stall_port = stall_listener.local_addr().unwrap().port();
    let stall_thread = thread::spawn(move || {
        if let Ok((_stream, _)) = stall_listener.accept() {
            thread::sleep(Duration::from_millis(600));
        }
    });
    let mut stall_peer = peer.clone();
    stall_peer.port = u64::from(stall_port);
    let (kind, _) = provider
        .remote_wire_query(&stall_peer, &ok_req)
        .expect_err("stalled peer must time out");
    assert_eq!(kind, FleetFailureKind::Timeout);
    let _ = stall_thread.join();

    // 9. Unreachable closed port -> FleetFailureKind::Unreachable
    let closed_listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);
    let mut dead_peer = peer.clone();
    dead_peer.port = u64::from(closed_port);
    let (kind, _) = provider
        .remote_wire_query(&dead_peer, &ok_req)
        .expect_err("closed port must fail");
    assert_eq!(kind, FleetFailureKind::Unreachable);
}

#[test]
fn s2_04_verified_peer_wire_query_uses_verified_https_without_downgrade() {
    struct WireVerifiedTransport {
        limits: Mutex<Vec<(Duration, Duration)>>,
        calls: Mutex<Vec<(String, ResourceWireQuery)>>,
    }

    impl VerifiedHttpsTransport for WireVerifiedTransport {
        fn post_exec_verified(
            &self,
            _https_url: &str,
            _cmd: &str,
            _connect_timeout: Duration,
            _read_timeout: Duration,
        ) -> Result<S2Response, S2Error> {
            unreachable!("should call post_wire_query_verified")
        }

        fn post_wire_query_verified(
            &self,
            https_url: &str,
            req: &ResourceWireQuery,
            connect_timeout: Duration,
            read_timeout: Duration,
        ) -> Result<S2Response, (FleetFailureKind, String)> {
            self.limits
                .lock()
                .unwrap()
                .push((connect_timeout, read_timeout));
            self.calls
                .lock()
                .unwrap()
                .push((https_url.to_owned(), req.clone()));
            Ok(S2Response::ScalarCount {
                domain: req.resource.name().to_owned(),
                count: 2,
            })
        }
    }

    let ambient_server = CountingHttpServer::start(|_| {
        (
            200,
            serde_json::to_vec(&S2Response::ScalarCount {
                domain: "ambient".into(),
                count: 99,
            })
            .unwrap(),
        )
    });

    let mut peer = sample_card("verified-wire-peer", 0);
    peer.address = "127.0.0.1".into();
    peer.port = u64::from(ambient_server.port);
    peer.trust = CardTrust::Verified;
    peer.https_url = "https://s2.verified-wire-peer.internal".into();

    let transport = Arc::new(WireVerifiedTransport {
        limits: Mutex::default(),
        calls: Mutex::new(Vec::new()),
    });
    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(None)
        .with_verified_transport(Some(
            Arc::clone(&transport) as Arc<dyn VerifiedHttpsTransport>
        ));

    let req = ResourceWireQuery::new(
        ResourcePath::COMPUTE_MEMORY_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let resp = provider
        .remote_wire_query(&peer, &req)
        .expect("verified wire_query should succeed over verified HTTPS");
    assert_eq!(
        resp,
        S2Response::ScalarCount {
            domain: "system.compute.memory.inventory".into(),
            count: 2,
        }
    );
    let custom =
        provider.with_exec_timeouts(Duration::from_millis(100), Duration::from_millis(125));
    custom.remote_wire_query(&peer, &req).unwrap();
    assert_eq!(
        *transport.limits.lock().unwrap(),
        vec![
            (Duration::from_secs(8), Duration::from_secs(20)),
            (Duration::from_millis(100), Duration::from_millis(125)),
        ]
    );
    assert_eq!(transport.calls.lock().unwrap().len(), 2);
    assert_eq!(
        ambient_server.hit_count(),
        0,
        "verified wire_query must NEVER touch ambient HTTP"
    );
}
