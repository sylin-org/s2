use super::*;
#[test]
fn is_mutating_remote_cmd_distinguishes_live_mutations_from_reads_and_dry_runs() {
    // Live mutating commands -> true
    assert!(is_mutating_remote_cmd("service/sshd do restart"));
    assert!(is_mutating_remote_cmd("service/sshd do start"));
    assert!(is_mutating_remote_cmd("service/sshd do stop"));
    assert!(is_mutating_remote_cmd("service/sshd do enable"));
    assert!(is_mutating_remote_cmd("service/sshd do disable"));
    assert!(is_mutating_remote_cmd("this service/sshd do restart"));
    assert!(is_mutating_remote_cmd(
        "set system.audio.playback.volume 50%"
    ));
    assert!(is_mutating_remote_cmd("set custom.remote.flag on"));
    assert!(is_mutating_remote_cmd("system.power do reboot"));
    assert!(is_mutating_remote_cmd("custom.remote do action"));
    assert!(is_mutating_remote_cmd(
        "system.compute.memory.inventory also service/sshd do restart"
    ));
    assert!(is_mutating_remote_cmd(
        "doctor then set system.audio.playback.volume 40%"
    ));

    // An invalid ratio has no trusted preview semantics.
    assert!(is_mutating_remote_cmd(
        "plan set system.audio.playback.volume 50"
    ));
    // Only recognized previews have a known effect.
    assert!(!is_mutating_remote_cmd("service/sshd plan restart"));
    assert!(!is_mutating_remote_cmd(
        "plan set system.audio.playback.volume 50%"
    ));
    assert!(is_mutating_remote_cmd("plan set custom.remote.flag on"));
    assert!(!is_mutating_remote_cmd("system.power plan reboot"));
    assert!(is_mutating_remote_cmd("custom.remote plan action"));
    assert!(!is_mutating_remote_cmd(
        "service/sshd plan restart then system.compute.memory.inventory"
    ));

    for unknown in [
        "devices",
        "services",
        "processes",
        "sockets",
        "unknown --dry-run",
    ] {
        assert!(is_mutating_remote_cmd(unknown), "{unknown}");
    }

    // Read-only queries -> false
    for ro in [
        "this",
        "doctor",
        "card",
        "memory",
        "this system.compute.memory.inventory count",
        "storage",
        "device.inventory",
        "service.inventory",
        "get service/sshd",
        "process.inventory",
        "socket.inventory",
        "metric.inventory",
        "setup",
        "get system.audio.playback.volume",
        "describe",
        "describe system.compute.memory.inventory",
        "help",
        "ask \"gpu vram\"",
        "snapshot",
    ] {
        assert!(!is_mutating_remote_cmd(ro), "`{ro}` must be read-only");
    }
}

#[test]
fn verified_peer_routes_strictly_through_verified_https_transport_without_ambient_http() {
    let ambient_server = CountingHttpServer::start(|_| {
        (
            200,
            serde_json::to_vec(&S2Response::ScalarCount {
                domain: "ambient_http".to_owned(),
                count: 99,
            })
            .unwrap(),
        )
    });

    let mut peer = sample_card("gpu-rig-02", 0);
    peer.address = "127.0.0.1".to_owned();
    peer.port = u64::from(ambient_server.port);
    peer.trust = CardTrust::Verified;
    peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

    let transport = Arc::new(RecordingVerifiedTransport::succeeding());
    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(None)
        .with_verified_transport(Some(
            Arc::clone(&transport) as Arc<dyn VerifiedHttpsTransport>
        ));

    let read_resp = provider
        .remote_exec(&peer, "memory")
        .expect("verified read should succeed over verified HTTPS");
    assert_eq!(
        read_resp,
        S2Response::ScalarCount {
            domain: "verified_https".to_owned(),
            count: 1,
        }
    );

    let mut_resp = provider
        .remote_exec(&peer, "service/sshd do restart")
        .expect("verified mutation should succeed over verified HTTPS");
    assert_eq!(
        mut_resp,
        S2Response::ScalarCount {
            domain: "verified_https".to_owned(),
            count: 1,
        }
    );

    assert_eq!(
        transport.recorded_calls(),
        vec![
            (
                "https://s2.gpu-rig-02.internal".to_owned(),
                "memory".to_owned()
            ),
            (
                "https://s2.gpu-rig-02.internal".to_owned(),
                "service/sshd do restart".to_owned()
            ),
        ]
    );
    assert_eq!(
        ambient_server.hit_count(),
        0,
        "verified peer must NEVER touch ambient HTTP"
    );
}

#[test]
fn verified_peer_transport_failure_never_silently_downgrades_to_ambient_http() {
    let ambient_server = CountingHttpServer::start(|_| {
        (
            200,
            serde_json::to_vec(&S2Response::ScalarCount {
                domain: "ambient_http".to_owned(),
                count: 99,
            })
            .unwrap(),
        )
    });

    let mut peer = sample_card("gpu-rig-02", 0);
    peer.address = "127.0.0.1".to_owned();
    peer.port = u64::from(ambient_server.port);
    peer.trust = CardTrust::Verified;
    peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

    // Case 1: TLS / connection failure on VerifiedHttpsTransport
    let failing_transport = Arc::new(RecordingVerifiedTransport::failing(
        "TLS certificate expired",
    ));
    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(None)
        .with_verified_transport(Some(
            Arc::clone(&failing_transport) as Arc<dyn VerifiedHttpsTransport>
        ));

    let err = provider
        .remote_exec(&peer, "memory")
        .expect_err("failed verified HTTPS must return error, not downgrade");
    assert!(
        err.to_string()
            .contains("verified Koi HTTPS transport unavailable"),
        "unexpected error: {err}"
    );
    assert!(
        err.to_string().contains("TLS certificate expired"),
        "unexpected error: {err}"
    );
    assert_eq!(failing_transport.recorded_calls().len(), 1);
    assert_eq!(
        ambient_server.hit_count(),
        0,
        "failed verified HTTPS must make ZERO ambient HTTP calls"
    );

    // Case 2: Verified peer with missing https_url
    let mut missing_route_peer = peer.clone();
    missing_route_peer.https_url.clear();
    let err_missing = provider
        .remote_exec(&missing_route_peer, "memory")
        .expect_err("verified peer without https_url must fail explicitly");
    assert!(
        err_missing
            .to_string()
            .contains("no downgrade to ambient HTTP"),
        "unexpected error: {err_missing}"
    );
    assert_eq!(ambient_server.hit_count(), 0);

    // Case 3: Absent/disabled Koi (no verified transport configured)
    let no_koi_provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![]).with_koi_url(None);
    let err_no_koi = no_koi_provider
        .remote_exec(&peer, "memory")
        .expect_err("verified peer with Koi disabled must not downgrade to ambient HTTP");
    assert!(
        err_no_koi
            .to_string()
            .contains("no downgrade to ambient HTTP"),
        "unexpected error: {err_no_koi}"
    );
    assert_eq!(ambient_server.hit_count(), 0);
}

#[test]
fn verified_peer_expired_trust_and_route_change_never_downgrade_to_ambient_http() {
    let ambient_server = CountingHttpServer::start(|_| {
        (
            200,
            serde_json::to_vec(&S2Response::ScalarCount {
                domain: "ambient_http".to_owned(),
                count: 99,
            })
            .unwrap(),
        )
    });

    // Mutable Koi fixture state:
    // 0 = verified with old route
    // 1 = route changed to new https URL
    // 2 = route removed
    // 3 = machine trust revoked/expired
    let mode = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let mode_c = Arc::clone(&mode);

    let koi_server = CountingHttpServer::start(move |req| {
        let phase = mode_c.load(Ordering::Acquire);
        if req.starts_with("GET /v1/status ") {
            (200, br#"{"api_version":"v1","counts":{},"revision":1,"uptime_ms":1,"attention_count":0,"version":"0.1.0-dev.0"}"#.to_vec())
        } else if req.starts_with("GET /v1/certmesh/https-info ") {
            if phase == 4 {
                return (503, b"temporarily unavailable".to_vec());
            }
            let body = match phase {
                5 => {
                    r#"{"active":true,"machine_name":"ctrl","mesh_routes":[{"prefix":"s2","machine":"other","url":"https://s2.other.internal"}]}"#
                }
                0 => {
                    r#"{"active":true,"space_name":"lab","suffix":"internal","machine_name":"ctrl","routes":[],"mesh_routes":[{"prefix":"s2","machine":"gpu-rig-02","url":"https://s2.gpu-rig-02.internal","address":"192.168.1.180"}]}"#
                }
                1 => {
                    r#"{"active":true,"space_name":"lab","suffix":"internal","machine_name":"ctrl","routes":[],"mesh_routes":[{"prefix":"s2","machine":"gpu-rig-02","url":"https://s2.gpu-rig-02-v2.internal","address":"192.168.1.180"}]}"#
                }
                _ => {
                    r#"{"active":true,"space_name":"lab","suffix":"internal","machine_name":"ctrl","routes":[],"mesh_routes":[]}"#
                }
            };
            (200, body.as_bytes().to_vec())
        } else if req.starts_with("POST /v1/query ") {
            if req.contains("\"machines\"") {
                let body = if phase == 3 {
                    r#"{"value":[{"machine_key_id":"mk_gpu2","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"gpu-rig-02","is_local":false,"state":"expired"}],"revision":1,"coverage":{"state":"available"}}"#
                } else {
                    r#"{"value":[{"machine_key_id":"mk_gpu2","duties":"","web_root_status":"ready","adopted_epoch":1,"adopted_number":1,"name":"gpu-rig-02","is_local":false,"state":"member"}],"revision":1,"coverage":{"state":"available"}}"#
                };
                (200, body.as_bytes().to_vec())
            } else {
                (
                    200,
                    br#"{"value":[],"revision":1,"coverage":{"state":"available"}}"#.to_vec(),
                )
            }
        } else {
            (404, br#"{"error":"not found"}"#.to_vec())
        }
    });

    let mut peer = sample_card("gpu-rig-02", 0);
    peer.address = "127.0.0.1".to_owned();
    peer.port = u64::from(ambient_server.port);
    peer.trust = CardTrust::Verified;
    peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

    let transport = Arc::new(RecordingVerifiedTransport::succeeding());
    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(Some(format!("http://127.0.0.1:{}", koi_server.port)))
        .with_verified_transport(Some(
            Arc::clone(&transport) as Arc<dyn VerifiedHttpsTransport>
        ));

    // Phase 1: Route changed -> must follow the fresh verified HTTPS route, never ambient HTTP.
    mode.store(1, Ordering::Release);
    provider
        .remote_exec(&peer, "doctor")
        .expect("route change to new verified HTTPS URL should succeed");
    assert_eq!(
        transport.recorded_calls(),
        vec![(
            "https://s2.gpu-rig-02-v2.internal".to_owned(),
            "doctor".to_owned()
        )]
    );

    // Phase 2: Route removed -> must fail explicitly, ZERO transport or ambient calls.
    mode.store(2, Ordering::Release);
    let removed_err = provider
        .remote_exec(&peer, "doctor")
        .expect_err("removed route must fail explicitly");
    assert!(
        removed_err.to_string().contains("zero remote S² routes")
            && removed_err
                .to_string()
                .contains("route present at discovery"),
        "unexpected error: {removed_err}"
    );
    assert_eq!(transport.recorded_calls().len(), 1);

    for (phase, expected) in [
        (4, "could not read Koi HTTPS route snapshot"),
        (5, "no matching S² route"),
    ] {
        mode.store(phase, Ordering::Release);
        let mut missing = peer.clone();
        missing.https_url.clear();
        let msg = provider
            .remote_exec(&missing, "doctor")
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains(expected) && msg.contains("no route at discovery"),
            "{msg}"
        );
    }

    // Phase 3: Trust expired -> must fail explicitly for both reads and mutations, ZERO ambient calls.
    mode.store(3, Ordering::Release);
    let expired_err = provider
        .remote_exec(&peer, "service/sshd do restart")
        .expect_err("expired trust must reject remote mutation");
    assert!(
        expired_err.to_string().contains("expired or been revoked"),
        "unexpected error: {expired_err}"
    );
    assert_eq!(transport.recorded_calls().len(), 1);
    assert_eq!(
        ambient_server.hit_count(),
        0,
        "expired trust / route changes must NEVER downgrade to ambient HTTP"
    );
}

#[test]
fn ambient_peer_rejects_live_mutations_but_allows_dry_run_and_read_only_without_koi() {
    let peer_card = sample_card("standalone-box", 0);
    let card_for_server = peer_card.clone();

    let ambient_server = CountingHttpServer::start(move |req| {
        if req.starts_with("GET /api/v1/s2?c=card ") {
            (
                200,
                serde_json::to_vec(&S2Response::Card(card_for_server.clone())).unwrap(),
            )
        } else if req.starts_with("POST /api/v1/s2 ") {
            (
                200,
                serde_json::to_vec(&S2Response::ScalarCount {
                    domain: "ambient_ok".to_owned(),
                    count: 7,
                })
                .unwrap(),
            )
        } else {
            (404, br#"{"error":"not found"}"#.to_vec())
        }
    });

    let static_url = format!("http://127.0.0.1:{}", ambient_server.port);
    let provider =
        MdnsFleetProvider::with_config(Duration::ZERO, vec![static_url]).with_koi_url(None);

    let cards = provider
        .discover_cards()
        .expect("standalone discovery without Koi should succeed");
    let peer = cards
        .iter()
        .find(|c| c.id == "standalone-box")
        .expect("standalone peer discovered");
    assert_eq!(peer.trust, CardTrust::Ambient);
    assert!(peer.https_url.is_empty());

    let hits_after_discover = ambient_server.hit_count();
    assert_eq!(hits_after_discover, 1);

    // Live mutation against Ambient peer MUST be rejected with ZERO HTTP requests sent!
    for mut_cmd in [
        "service/sshd do restart",
        "set system.audio.playback.volume 50%",
        "system.power do reboot",
    ] {
        let err = provider
            .remote_exec(peer, mut_cmd)
            .expect_err("live mutation on ambient peer must be refused");
        assert!(
            err.to_string().contains("refusing remote mutation"),
            "unexpected error for `{mut_cmd}`: {err}"
        );
        assert!(
            err.to_string().contains("no downgrade to ambient HTTP"),
            "unexpected error for `{mut_cmd}`: {err}"
        );
    }
    assert_eq!(
        ambient_server.hit_count(),
        hits_after_discover,
        "rejected ambient mutations must send ZERO HTTP calls"
    );

    // Dry-run and read-only queries against Ambient peer succeed cleanly without Koi.
    let dry_resp = provider
        .remote_exec(peer, "service/sshd plan restart")
        .expect("dry-run on ambient peer should succeed");
    assert_eq!(
        dry_resp,
        S2Response::ScalarCount {
            domain: "ambient_ok".to_owned(),
            count: 7,
        }
    );

    let read_resp = provider
        .remote_exec(peer, "memory")
        .expect("read-only query on ambient peer should succeed");
    assert_eq!(
        read_resp,
        S2Response::ScalarCount {
            domain: "ambient_ok".to_owned(),
            count: 7,
        }
    );
    assert_eq!(ambient_server.hit_count(), hits_after_discover + 2);
}

#[test]
fn default_koi_verified_transport_reports_explicit_boundary_when_membership_unavailable() {
    let ambient_server = CountingHttpServer::start(|_| {
        (
            200,
            serde_json::to_vec(&S2Response::ScalarCount {
                domain: "ambient_http".to_owned(),
                count: 99,
            })
            .unwrap(),
        )
    });

    let mut peer = sample_card("gpu-rig-02", 0);
    peer.address = "127.0.0.1".to_owned();
    peer.port = u64::from(ambient_server.port);
    peer.trust = CardTrust::Verified;
    peer.https_url = "https://s2.gpu-rig-02.internal".to_owned();

    // Point Koi to an unreachable port with the default KoiVerifiedTransport.
    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(Some("http://127.0.0.1:1".to_owned()));

    let err = provider
        .remote_exec(&peer, "memory")
        .expect_err("unreachable Koi must fail explicitly for verified peer");
    assert!(
        err.to_string()
            .contains("verified Koi HTTPS transport unavailable"),
        "unexpected error: {err}"
    );
    assert_eq!(
        ambient_server.hit_count(),
        0,
        "unreachable Koi must NEVER fall back to ambient HTTP for verified peer"
    );

    // An unavailable membership snapshot must fail before opening IPC.
    let offline_koi =
        CountingHttpServer::start(|_| (503, br#"{"error":"membership unavailable"}"#.to_vec()));
    let transport = KoiVerifiedTransport::new(KoiBridge::new(Some(format!(
        "http://127.0.0.1:{}",
        offline_koi.port
    ))));
    let member_err = transport
        .post_exec_verified(
            "https://s2.gpu-rig-02.internal",
            "memory",
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .expect_err("missing membership must return explicit error");
    assert!(
        member_err.to_string().contains("member"),
        "unexpected membership error: {member_err}"
    );
}

#[test]
fn longer_member_deadline_requires_a_valid_security_preview() {
    use crate::trust::classify;
    assert!(classify("update plan install scope=security").security_preview);
    for cmd in [
        "update do install scope=security",
        "update plan install scope=security scope=security",
        "update plan install scope=software",
        "power plan cancel",
        "get cpu.usage",
    ] {
        assert!(!classify(cmd).security_preview, "{cmd}");
    }
}

#[test]
fn member_deadlines_preserve_explicit_overrides_and_do_not_replay() {
    let mut peer = sample_card("member", 0);
    peer.trust = CardTrust::Verified;
    peer.https_url = "https://s2.member.internal".into();
    let transport = Arc::new(RecordingVerifiedTransport::failing("timed out"));
    let provider = MdnsFleetProvider::with_config(Duration::ZERO, vec![])
        .with_koi_url(None)
        .with_verified_transport(Some(transport.clone()));
    let custom = provider
        .clone()
        .with_exec_timeouts(Duration::from_millis(90), Duration::from_millis(140));
    let mut expected = Vec::new();
    for (cmd, connect, read) in [
        ("get cpu.usage", 8, 20),
        ("power plan cancel", 8, 20),
        ("update plan install scope=security", 8, 50),
        ("power do cancel", 2, 6),
        ("update do install scope=security", 2, 6),
    ] {
        assert!(provider.remote_exec(&peer, cmd).is_err());
        expected.push((Duration::from_secs(connect), Duration::from_secs(read)));
        assert!(custom.remote_exec(&peer, cmd).is_err());
        expected.push((Duration::from_millis(90), Duration::from_millis(140)));
    }
    assert_eq!(*transport.limits.lock().unwrap(), expected);
}
