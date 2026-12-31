use super::*;
use s2_engine::{FixtureAdapter, S2Engine};
use std::sync::Arc;

fn fixture_engine() -> Arc<S2Engine> {
    Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)))
}

#[test]
fn member_guidance_round_trips_and_cannot_escape_scope() {
    let subject = Subject::Member("lab-node");
    for cmd in [
        "this",
        "doctor",
        "card",
        "snapshot",
        "describe",
        "ask gpu",
        "service.inventory",
    ] {
        let response = fixture_engine().execute_str(cmd).unwrap();
        let text = render_for(&response, subject);
        assert!(!text.contains("(this)"), "{text}");
        assert!(!text.contains("s2 watch"), "{text}");
        for line in text.lines().map(str::trim) {
            if let Some(hints) = line
                .strip_prefix("next: ")
                .or_else(|| line.strip_prefix("inspect: "))
            {
                for hint in hints.split("  |  ") {
                    assert!(hint.starts_with("s2 fleet/lab-node"), "{hint}");
                    s2_engine::parse_command_str(&hint[3..])
                        .unwrap()
                        .plan()
                        .unwrap();
                }
            }
        }
        if cmd == "this" {
            assert!(text.contains("s2 fleet/lab-node doctor"));
            assert!(text.contains("s2 fleet/lab-node snapshot"));
            assert!(text.contains("inspect: s2 fleet/lab-node"));
        }
    }
    for bad in [
        "s2 watch service.inventory",
        "s2 fleet/all doctor",
        "s2 doctor then snapshot",
        "s2 doctor\ns2 card",
    ] {
        assert!(subject.command(bad).is_none(), "{bad}");
    }
    for name in ["all", "*", "", "a then b", "x/y"] {
        assert!(Subject::Member(name).command("s2 doctor").is_none());
    }
}

#[test]
fn observer_identity_cannot_be_supplied_by_a_peer() {
    let response = fixture_engine().execute_str("this").unwrap();
    assert!(
        !response
            .json_text(false)
            .unwrap()
            .contains(r#""target":"this""#)
    );
    let mut peer = FleetHostResponse {
        host: "different-name".into(),
        local_read: true,
        response,
    };
    let encoded = serde_json::to_value(&peer).unwrap();
    assert!(encoded.get("local_read").is_none());
    assert!(render_for(&peer.response, Subject::of(&peer)).contains("(this)"));
    let mut spoofed = encoded;
    spoofed["local_read"] = json!(true);
    peer = serde_json::from_value(spoofed).unwrap();
    let remote = render_for(&peer.response, Subject::of(&peer));
    assert!(!remote.contains("(this)"));
    assert!(remote.contains("executor"));
}

#[test]
fn renders_all_cold_discovery_responses_without_ansi() {
    let engine = fixture_engine();

    for cmd in [
        "help",
        "describe",
        "describe system.device.inventory",
        "describe system.service.inventory",
        r#"ask "gpu vram""#,
    ] {
        let resp = engine.execute_str(cmd).expect(cmd);
        let text = render_response(&resp);
        assert!(!text.is_empty(), "empty render for `{cmd}`");
        assert!(
            !text.contains('\x1b'),
            "ANSI escape found in render for `{cmd}`"
        );
    }

    let help = render_response(&engine.execute_str("help").unwrap());
    assert!(help.contains("s2 card"));
    assert!(help.contains("s2 doctor"));
    for command in [
        "fleet/all doctor",
        "snapshot <file>",
        "diff <snapshot>",
        "serve",
        "launch",
        "explain",
        "install",
        "logs",
        "history",
        "setup",
        "mcp",
    ] {
        assert!(help.contains(&format!("s2 {command}")));
    }
    assert!(help.contains("--json"));
    assert!(help.contains("service/Spooler plan restart"));

    let ov = render_response(&engine.execute_str("describe").unwrap());
    assert!(ov.contains("RESOURCE"));
    assert!(ov.contains("SHAPE"));
    assert!(ov.contains("system.service.inventory"));

    let dev = render_response(
        &engine
            .execute_str("describe system.device.inventory")
            .unwrap(),
    );
    assert!(dev.contains("[synthetic]"));
    assert!(dev.contains("port.connector"));
    assert!(dev.contains("SUB-COLLECTIONS (having):"));

    let ask = render_response(&engine.execute_str(r#"ask "gpu vram""#).unwrap());
    assert!(ask.contains("#1 ["));
    assert!(ask.contains("run    :"));
    assert!(ask.contains("web    :"));
}

#[test]
fn renders_host_rollup_and_doctor_cards() {
    let engine = fixture_engine();

    let rollup = render_response(&engine.execute_str("this").unwrap());
    assert!(rollup.contains("HOST TRIAGE: node-zero"));
    assert!(rollup.contains("dram"));
    assert!(rollup.contains("gpu / vram"));
    assert!(rollup.contains("GiB") || rollup.contains("TiB"));
    assert!(rollup.contains("system.service.inventory"));
    assert!(rollup.contains("sockets"));
    assert!(rollup.contains("ATTENTION"));
    assert!(!rollup.contains('\x1b'));

    let doctor = render_response(&engine.execute_str("this doctor").unwrap());
    assert!(doctor.contains("DOCTOR AUDIT: node-zero"));
    assert!(doctor.contains("DEVICE_LINK_FULL_SPEED"));
    assert!(doctor.contains("SERVICE_NOT_CRASHED"));
    assert!(doctor.contains("SENSITIVE_PORT_EXPOSURE"));
    assert!(doctor.contains("inspect:"));
}

#[test]
fn renders_aggregate_columns_and_page_cursor() {
    let engine = S2Engine::isolated(std::sync::Arc::new(s2_engine::FixtureAdapter));
    let groups = engine.execute_str(r#"system.service.inventory group_by status aggregate '{"service_total":{"op":"count"}}'"#).unwrap();
    assert!(
        render_response(&groups)
            .to_lowercase()
            .contains("service_total")
    );
    let page = engine
        .execute_str("system.service.inventory orderby id take 1 page")
        .unwrap();
    let rendered = render_response(&page);
    let S2Response::QueryPage {
        next_cursor: Some(cursor),
        ..
    } = page
    else {
        panic!("expected another page")
    };
    assert!(rendered.contains(&cursor));
}

#[test]
fn renders_query_table_and_single_row_vertical_card() {
    let engine = fixture_engine();

    // Multi-row services query uses concise default summary columns.
    let multi = render_response(&engine.execute_str("this system.service.inventory").unwrap());
    assert!(multi.contains("SYSTEM.SERVICE.INVENTORY"));
    assert!(multi.contains("working_set_mb"));
    assert!(multi.contains("exposure"));
    assert!(multi.contains("dependents_running"));
    assert!(multi.contains("description"));
    assert!(multi.contains("rows: 4 (of 4 total)"));
    // Default summary hides verbose binary_path column.
    assert!(!multi.contains("binary_path"));

    // `details` includes all columns.
    let detailed = render_response(
        &engine
            .execute_str("this system.service.inventory details")
            .unwrap(),
    );
    assert!(detailed.contains("binary_path"));
    assert!(detailed.contains("exit_code_meaning"));
    assert!(detailed.contains("recovery_action"));

    // Single-row point lookup renders as a vertical key-value card with every field untruncated.
    let one = render_response(
        &engine
            .execute_str("service.inventory where id=Spooler details")
            .unwrap(),
    );
    assert!(one.contains("id                 : Spooler"));
    assert!(one.contains("description        :"));
    assert!(one.contains("exit_code_meaning  : ERROR_PROCESS_ABORTED"));
    assert!(one.contains("trigger_started    :"));
    assert!(one.contains("recovery_action    : restart"));
    assert!(one.contains("depends_on_count   : 1"));
    assert!(one.contains("listening_ports    : 0"));
    assert!(one.contains("binary_path        :"));
    assert!(one.contains("account            : LocalSystem"));
    assert!(one.contains("rows: 1 (of 4 total)"));

    // Single-row device point lookup shows full enriched hardware/driver metadata untruncated.
    let dev_one = render_response(
        &engine
            .execute_str("device.inventory where id=gpu-0 details")
            .unwrap(),
    );
    assert!(dev_one.contains("link_detail        : PCIe Gen4 x16"));
    assert!(dev_one.contains("problem_reason     : OK"));
    assert!(dev_one.contains("driver_version     : 32.0.15.6636"));
    assert!(dev_one.contains("driver_date        : 2025-12-03"));
    assert!(dev_one.contains("export_target      : memory/vram-gpu-0"));
    assert!(dev_one.contains("native_instance_id : PCI\\VEN_10DE&DEV_2684"));
    assert!(dev_one.contains("rows: 1 (of 5 total)"));
}

#[test]
fn renders_scalars_mutations_batches_and_json_errors() {
    let engine = fixture_engine();

    let count_text = render_response(
        &engine
            .execute_str("this system.service.inventory where status=up count")
            .unwrap(),
    );
    assert_eq!(count_text, "COUNT (system.service.inventory): 3");

    let exists_text = render_response(
        &engine
            .execute_str("this system.device.inventory where bus.bottlenecked exists")
            .unwrap(),
    );
    assert_eq!(exists_text, "EXISTS (system.device.inventory): true");

    let mut_text = render_response(
        &engine
            .execute_str("this service/Spooler plan restart")
            .unwrap(),
    );
    assert!(mut_text.contains("RECEIPT: service/Spooler restart [PLAN]"));
    assert!(mut_text.contains("planned_dry_run"));
    assert!(!mut_text.contains("blast_radius  :"));
    assert!(mut_text.contains("native_action : sc.exe stop Spooler && sc.exe start Spooler"));
    assert!(mut_text.contains("inspect       : sc.exe qc Spooler"));

    // Stopping RpcSs reports running dependent blast radius warning line.
    let blast_text = render_response(&engine.execute_str("this service/RpcSs plan stop").unwrap());
    assert!(blast_text.contains("RECEIPT: service/RpcSs stop [PLAN]"));
    assert!(blast_text.contains("blast_radius  : 1 running dependent service [Dhcp]"));

    let batch_text = render_response(
        &engine
            .execute_str(
                "this system.compute.memory.inventory also system.storage.volume.inventory",
            )
            .unwrap(),
    );
    assert!(batch_text.contains("BATCH (concurrent, 2 steps)"));
    assert!(batch_text.contains("--- step 1/2 ---"));
    assert!(batch_text.contains("--- step 2/2 ---"));

    // JSON error serialization
    let err = engine.execute_str("this bogusdomain").unwrap_err();
    let json_err = render_error(&err, true, true);
    let parsed: Value = serde_json::from_str(&json_err).unwrap();
    assert!(parsed["error"].as_str().unwrap().contains("bogusdomain"));
    assert_eq!(parsed["kind"], "parse");
}

#[test]
fn table_headers_use_exact_field_names_for_agent_copy_paste() {
    let engine = fixture_engine();
    let devs = render_response(&engine.execute_str("this system.device.inventory").unwrap());
    assert!(devs.contains("port.connector"));
    assert!(devs.contains("link_detail"));
    assert!(devs.contains("bus.bottlenecked"));
    assert!(devs.contains("parent_id"));
    assert!(devs.contains("export_target"));
    assert!(devs.contains("driver_service"));
    assert!(devs.contains("PCIe Gen4 x16"));
    assert!(devs.contains("USB 2.0 (480 / 10000 Mbps)"));
    assert!(devs.contains("1000 / 2500 Mbps"));
    assert!(devs.contains("disk-ctrl-0"));
    assert!(devs.contains("storage/c"));
}

#[test]
fn mutation_receipt_truncates_large_blast_radius_to_ten_with_remainder() {
    let services: Vec<String> = (1..=81).map(|i| format!("Svc{i:02}")).collect();
    let receipt = MutationReceipt {
        domain: "system.service.inventory".into(),
        entity_id: "RpcSs".into(),
        verb: "stop".into(),
        dry_run: true,
        outcome: ReceiptOutcome::planned_dry_run,
        converged: false,
        backend: "win32/scm".into(),
        elevation_required: true,
        pre_status: "up".into(),
        post_status: "up".into(),
        expected_status: "down".into(),
        elapsed_ms: 0,
        blast_radius_count: 81,
        blast_radius: services,
        impact: None,
        horizontal_routes: Vec::new(),
        message: "Dry-run plan".into(),
        native_action: "sc.exe stop RpcSs".into(),
        inspect_native: "sc.exe qc RpcSs".into(),
    };
    let rendered = render_response(&S2Response::Mutation(receipt));
    assert!(rendered.contains(
        "blast_radius  : 81 running dependent services [Svc01, Svc02, Svc03, Svc04, Svc05, Svc06, Svc07, Svc08, Svc09, Svc10, ... (+71 more)]"
    ));
}

#[test]
fn mutation_receipt_renders_unavailable_and_structured_service_impact_plans() {
    use s2_spec::{ServiceImpactPlan, ServiceVerb};

    let unavailable = MutationReceipt {
        domain: "system.service.inventory".into(),
        entity_id: "RpcSs".into(),
        verb: "stop".into(),
        dry_run: true,
        outcome: ReceiptOutcome::planned_dry_run,
        converged: false,
        backend: "windows/win32-scm".into(),
        elevation_required: true,
        pre_status: "up".into(),
        post_status: "up".into(),
        expected_status: "down".into(),
        elapsed_ms: 0,
        blast_radius_count: 0,
        blast_radius: Vec::new(),
        impact: Some(ServiceImpactPlan::unavailable(
            "RpcSs",
            ServiceVerb::stop,
            "SCM ERROR_ACCESS_DENIED",
        )),
        horizontal_routes: Vec::new(),
        message: "Dry-run plan; impact unknown (coverage=unavailable: SCM ERROR_ACCESS_DENIED)"
            .into(),
        native_action: "sc.exe stop RpcSs".into(),
        inspect_native: "sc.exe qc RpcSs".into(),
    };
    let unavail_text = render_response(&S2Response::Mutation(unavailable));
    assert!(
        unavail_text
            .contains("  impact        : UNKNOWN (coverage=unavailable: SCM ERROR_ACCESS_DENIED)")
    );
    assert!(!unavail_text.contains("0 dependents"));

    let structured = MutationReceipt {
        domain: "system.service.inventory".into(),
        entity_id: "db".into(),
        verb: "disable".into(),
        dry_run: true,
        outcome: ReceiptOutcome::planned_dry_run,
        converged: false,
        backend: "linux/systemd".into(),
        elevation_required: true,
        pre_status: "auto".into(),
        post_status: "auto".into(),
        expected_status: "disabled".into(),
        elapsed_ms: 0,
        blast_radius_count: 2,
        blast_radius: vec!["api".into(), "dormant".into()],
        impact: Some(ServiceImpactPlan {
            target_id: "db".into(),
            verb: ServiceVerb::disable,
            coverage: CoverageState::Available,
            coverage_reason: None,
            immediate_confirmed: Vec::new(),
            immediate_potential: Vec::new(),
            next_boot_confirmed: vec!["api".into(), "dormant".into()],
            next_boot_potential: vec!["metrics".into()],
        }),
        horizontal_routes: Vec::new(),
        message: "Dry-run plan".into(),
        native_action: "systemctl disable db".into(),
        inspect_native: "systemctl status db".into(),
    };
    let structured_text = render_response(&S2Response::Mutation(structured));
    assert!(
        structured_text.contains("blast_radius  : 2 autostart dependent services [api, dormant]")
    );
    assert!(
        structured_text
            .contains("impact (boot) : 2 confirmed [api, dormant] | 1 potential [metrics]")
    );
    assert!(!structured_text.contains("impact (now)"));
}

#[test]
fn renders_machine_card_and_lan_summary_table() {
    use s2_engine::FixtureFleetProvider;

    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    ));

    let card_resp = engine.execute_str("this card").expect("this card");
    let card_text = render_response(&card_resp);
    assert!(card_text.contains("MACHINE CARD: node-zero (local)"));
    assert!(card_text.contains("trust        : local"));
    assert!(!card_text.contains("https_url    :"));
    assert!(card_text.contains("os / arch    : windows |"));
    assert!(card_text.contains("cpu          :"));
    assert!(card_text.contains("memory       :"));
    assert!(card_text.contains("MiB DRAM |"));
    assert!(card_text.contains("MiB VRAM"));
    assert!(card_text.contains("storage      :"));
    assert!(card_text.contains("health       : attention"));
    assert!(card_text.contains("capabilities :"));
    assert!(!card_text.contains('\x1b'));

    let lan_resp = engine
        .execute_str("peer.inventory")
        .expect("peer.inventory");
    let lan_text = render_response(&lan_resp);
    assert!(
        lan_text.starts_with("SYSTEM.PEER.INVENTORY ("),
        "unexpected lan header:\n{lan_text}"
    );
    for col in [
        "id",
        "trust",
        "os",
        "arch",
        "cpu_cores",
        "dram_mb",
        "vram_mb",
        "storage_gb",
        "health",
        "anomalies",
        "address",
        "port",
        "mode",
    ] {
        assert!(
            lan_text.contains(col),
            "missing lan column `{col}`:\n{lan_text}"
        );
    }
    assert!(
        lan_text.contains("rows: "),
        "expected row footer:\n{lan_text}"
    );
}

#[test]
fn renders_verified_card_https_url_and_grouped_explain_trace() {
    use s2_spec::{CardHealth, CardMode, CardTrust, ExplainStep};

    let verified_card = MachineCard {
        id: "stone-ember".into(),
        address: "192.168.1.42".into(),
        port: 7722,
        os: "linux".into(),
        distro: "Ubuntu 24.04".into(),
        arch: "x86_64".into(),
        init: "systemd".into(),
        mode: CardMode::Ro,
        cpu_brand: "AMD Ryzen 7".into(),
        cpu_cores: 8,
        cpu_threads: 16,
        dram_mb: 32768,
        gpu: "RTX 4070".into(),
        vram_mb: 12288,
        storage_gb: 1000,
        storage_buses: vec!["nvme".into()],
        caps: vec!["gpu".into(), "nvme".into()],
        health: CardHealth::Ok,
        anomalies: 0,
        coverage: s2_spec::CoverageState::Available,
        trust: CardTrust::Verified,
        https_url: "https://s2.stone-ember.internal".into(),
    };
    let card_text = render_response(&S2Response::Card(verified_card));
    assert!(card_text.contains("trust        : verified"));
    assert!(card_text.contains("https_url    : https://s2.stone-ember.internal"));
    assert!(!card_text.contains('\x1b'));

    let report = ExplainReport {
        target: "s2".into(),
        koi_connected: true,
        verdict: "Healthy end-to-end: Koi HTTPS route backed by listening socket".into(),
        steps: vec![
            ExplainStep {
                axis: "horizontal".into(),
                layer: "koi.dns".into(),
                status: "ok".into(),
                detail: "s2.node-zero.internal -> 192.168.1.10".into(),
            },
            ExplainStep {
                axis: "vertical".into(),
                layer: "s2.sockets".into(),
                status: "ok".into(),
                detail: "tcp 127.0.0.1:7722 listening (pid 412)".into(),
            },
        ],
        inspect_cmds: vec![
            "s2 system.network.socket.inventory where port=7722".into(),
            "s2 process[412]".into(),
        ],
    };
    let explain_text = render_response(&S2Response::Explain(report));
    assert!(explain_text.contains("EXPLAIN: s2 [mesh + host]"));
    assert!(explain_text.contains("Network and routing"));
    assert!(explain_text.contains("This machine"));
    assert!(explain_text.contains("koi.dns"));
    assert!(explain_text.find("koi.dns").unwrap() < explain_text.find("s2.sockets").unwrap());
    assert!(explain_text.find("s2.sockets").unwrap() < explain_text.find("Diagnosis").unwrap());
    assert!(!explain_text.ends_with('\n'));
    assert!(!explain_text.contains('\x1b'));
    assert_eq!(
        explain_text.lines().last(),
        Some("next: s2 system.network.socket.inventory where port=7722  |  s2 doctor")
    );
}

#[test]
fn renders_snapshot_diff_and_fleet_result() {
    use s2_spec::ServiceDelta;
    use std::collections::BTreeMap;

    let snap = HostSnapshot {
        coverage: s2_spec::ObservationCoverage::from_sources(vec![
            s2_spec::SourceObservation::available(
                "system.process.inventory",
                "fixture",
                2,
                1000,
                None,
            ),
        ]),
        memory_sources: BTreeMap::new(),
        timestamp_ms: 1_700_000_000_000,
        hostname: "node-zero".into(),
        dram_used_mb: 12_288,
        vram_used_mb: 4_096,
        sockets: vec!["tcp 127.0.0.1:7722 (s2)".into()],
        services: BTreeMap::from([
            ("EventLog".into(), "up".into()),
            ("Spooler".into(), "down".into()),
        ]),
        process_names: BTreeMap::from([(100, "init".into()), (200, "s2".into())]),
        anomaly_keys: vec!["system.service.inventory:SERVICE_NOT_CRASHED:Spooler".into()],
    };
    let snap_text = render_response(&S2Response::Snapshot {
        snapshot: snap.clone(),
        saved_to: Some("baseline.json".into()),
    });
    assert!(snap_text.contains("HOST SNAPSHOT: node-zero"));
    assert!(snap_text.contains("saved_to  : baseline.json"));
    assert!(snap_text.contains("12288 MiB DRAM used | 4096 MiB VRAM used"));
    assert!(snap_text.contains("1 sockets | 2 services | 2 processes | 1 anomalies"));

    let clean_diff = HostDiff::between(&snap, &snap).unwrap();
    let clean_text = render_response(&S2Response::Diff(clean_diff));
    assert!(clean_text.contains("HOST DIFF: node-zero [CLEAN]"));
    assert!(clean_text.contains("DRAM 0 MiB | VRAM 0 MiB"));
    assert!(clean_text.contains("no structural drift"));

    let drift = HostDiff {
        baseline_hostname: "node-zero".into(),
        baseline_timestamp_ms: 1_000,
        current_timestamp_ms: 2_000,
        dram_delta_mb: 512,
        vram_delta_mb: -256,
        sockets_added: vec!["tcp 0.0.0.0:8080 (nginx)".into()],
        sockets_removed: vec!["tcp 127.0.0.1:7722 (s2)".into()],
        services_changed: vec![ServiceDelta {
            id: "Spooler".into(),
            before: "down".into(),
            after: "up".into(),
        }],
        processes_added: vec!["nginx (pid 300)".into()],
        processes_removed: vec!["s2 (pid 200)".into()],
        anomalies_added: vec!["sockets:SENSITIVE_PORT_EXPOSURE:tcp-0.0.0.0:5432".into()],
        anomalies_removed: vec!["system.service.inventory:SERVICE_NOT_CRASHED:Spooler".into()],
        clean: false,
    };
    let drift_text = render_response(&S2Response::Diff(drift));
    assert!(drift_text.contains("HOST DIFF: node-zero [DRIFT DETECTED]"));
    assert!(drift_text.contains("DRAM +512 MiB | VRAM -256 MiB"));
    assert!(drift_text.contains("+ tcp 0.0.0.0:8080 (nginx)"));
    assert!(drift_text.contains("- tcp 127.0.0.1:7722 (s2)"));
    assert!(drift_text.contains("~ Spooler: down -> up"));
    assert!(drift_text.contains("+ nginx (pid 300)"));
    assert!(drift_text.contains("- s2 (pid 200)"));
    assert!(drift_text.contains("+ sockets:SENSITIVE_PORT_EXPOSURE:tcp-0.0.0.0:5432"));
    assert!(drift_text.contains("- system.service.inventory:SERVICE_NOT_CRASHED:Spooler"));

    let fleet_resp = S2Response::FleetResult {
        target: "all".into(),
        scope: FleetOrderScope::PerHost,
        queried_hosts: vec!["gpu-rig-01".into(), "dead-box".into()],
        skipped_hosts: vec!["pi-zero".into()],
        failures: vec![FleetHostFailure {
            host: "dead-box".into(),
            kind: s2_spec::FleetFailureKind::Unreachable,
            error: "connection refused".into(),
        }],
        results: vec![FleetHostResponse {
            local_read: false,
            host: "gpu-rig-01".into(),
            response: S2Response::ScalarCount {
                domain: "system.compute.memory.inventory".into(),
                count: 2,
            },
        }],
        peer_outcomes: Vec::new(),
        aggregation: None,
    };
    let fleet_text = render_response(&fleet_resp);
    assert!(fleet_text.contains("FLEET RESULT: fleet/all (queried: 2, skipped: 1, failures: 1)"));
    assert!(fleet_text.contains("skipped : pi-zero (pruned by capability card)"));
    assert!(fleet_text.contains("--- gpu-rig-01 ---"));
    assert!(fleet_text.contains("COUNT (system.compute.memory.inventory): 2"));
    assert!(fleet_text.contains("FAILURES (1):"));
    assert!(fleet_text.contains("- dead-box: connection refused"));
    assert!(!fleet_text.contains('\x1b'));
}

#[test]
fn render_ask_clearly_marks_cold_catalog_and_avoids_ambiguous_ok() {
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    let ask = engine.ask("audit os issues");
    let first_domain = ask.matches[0].domain.clone();
    let text = render_response(&S2Response::Ask(ask));
    assert!(text.contains("ASK CATALOG: \"audit os issues\""));
    assert!(
        text.contains(
            "Command directions only — run one of the commands below for live host data."
        )
    );
    assert!(text.contains("  run    : s2 system.host.audit"));
    assert!(text.contains("(permissions: ready)"));
    assert!(!text.contains("auth: ok"));
    assert_eq!(
        text.lines().last(),
        Some(
            format!("next: run a command above  |  s2 doctor  |  s2 describe {first_domain}")
                .as_str()
        )
    );
    assert!(!text.contains('\x1b'));
}

#[test]
fn renders_uniform_next_affordance_across_all_primary_renderers() {
    use s2_engine::FixtureFleetProvider;
    use s2_spec::ServiceDelta;
    use std::collections::BTreeMap;

    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    ));

    let assert_footer = |label: &str, text: &str, expected_last_line: &str| {
        assert!(!text.contains('\x1b'), "ANSI escape found in {label}");
        assert!(!text.ends_with('\n'), "trailing newline found in {label}");
        assert_eq!(
            text.lines().last(),
            Some(expected_last_line),
            "unexpected next footer for {label}:\n{text}"
        );
    };

    // 1. ask (matches and no matches)
    let ask_match = engine.ask("gpu vram");
    let ask_first = ask_match.matches[0].domain.clone();
    assert_footer(
        "ask (matches)",
        &render_response(&S2Response::Ask(ask_match)),
        &format!("next: run a command above  |  s2 doctor  |  s2 describe {ask_first}"),
    );
    let ask_empty = AskResponse {
        query: "zzz_unmatched_query".into(),
        target: "this".into(),
        cold_inert: true,
        matches: Vec::new(),
        tip: String::new(),
    };
    assert_footer(
        "ask (no matches)",
        &render_response(&S2Response::Ask(ask_empty)),
        "next: run a command above  |  s2 doctor  |  s2 describe",
    );

    // 2. describe overview
    let ov = render_response(&engine.execute_str("describe").unwrap());
    assert_footer(
        "describe overview",
        &ov,
        "next: s2 doctor  |  s2 this  |  s2 describe <resource>  |  s2 ask \"<goal>\"",
    );

    // 3. describe domain variants: lan, this, card, doctor, devices
    assert_footer(
        "describe system.peer.inventory",
        &render_response(
            &engine
                .execute_str("describe system.peer.inventory")
                .unwrap(),
        ),
        "next: s2 peer.inventory  |  s2 fleet/all doctor  |  s2 watch system.peer.inventory",
    );
    assert_footer(
        "describe host",
        &render_response(&engine.execute_str("describe host").unwrap()),
        "next: s2 this  |  s2 doctor  |  s2 snapshot",
    );
    assert_footer(
        "describe card",
        &render_response(&engine.execute_str("describe card").unwrap()),
        "next: s2 card  |  s2 doctor  |  s2 snapshot",
    );
    assert_footer(
        "describe doctor",
        &render_response(&engine.execute_str("describe doctor").unwrap()),
        "next: s2 doctor  |  s2 this  |  s2 snapshot",
    );
    assert_footer(
        "describe system.device.inventory",
        &render_response(
            &engine
                .execute_str("describe system.device.inventory")
                .unwrap(),
        ),
        "next: s2 system.device.inventory  |  s2 watch system.device.inventory  |  s2 doctor",
    );

    // 4. host rollup (`s2 this`)
    let this_text = render_response(&engine.execute_str("this").unwrap());
    assert!(this_text.contains("s2 doctor"));
    assert_footer(
        "this",
        &this_text,
        "next: s2 doctor  |  s2 card  |  s2 snapshot  |  s2 watch system.service.inventory",
    );

    // 5. card (`s2 card`)
    let card_text = render_response(&engine.execute_str("this card").unwrap());
    assert_footer(
        "card",
        &card_text,
        "next: s2 doctor  |  s2 peer.inventory  |  s2 snapshot  |  s2 watch system.service.inventory",
    );

    // 6. doctor (with findings and healthy/no findings)
    let doctor_resp = engine.execute_str("this doctor").unwrap();
    let first_inspect = match &doctor_resp {
        S2Response::Doctor(report) => report.findings[0].inspect_cmd.clone(),
        other => panic!("expected Doctor response, got {other:?}"),
    };
    assert_footer(
        "doctor (findings)",
        &render_response(&doctor_resp),
        &format!("next: {first_inspect}  |  s2 snapshot  |  s2 watch system.service.inventory"),
    );
    let healthy_doctor = DoctorReport {
        hostname: "node-zero".into(),
        health: CardHealth::Ok,
        coverage: s2_spec::ObservationCoverage::from_sources(vec![
            s2_spec::SourceObservation::available(
                "system.compute.memory.inventory",
                "test/adapter",
                12,
                1_700_000_000_000,
                None,
            ),
        ]),
        anomaly_count: 0,
        total_checks_evaluated: 12,
        findings: Vec::new(),
    };
    assert_footer(
        "doctor (healthy)",
        &render_response(&S2Response::Doctor(healthy_doctor)),
        "next: s2 this  |  s2 card  |  s2 snapshot  |  s2 watch system.service.inventory",
    );

    // 7. query results: devices (multi-row, single-row, empty) and lan (with peer id and empty)
    assert_footer(
        "devices (multi)",
        &render_response(&engine.execute_str("this system.device.inventory").unwrap()),
        "next: s2 describe system.device.inventory  |  s2 watch system.device.inventory  |  s2 doctor",
    );
    assert_footer(
        "devices (single)",
        &render_response(
            &engine
                .execute_str("device.inventory where id=gpu-0 details")
                .unwrap(),
        ),
        "next: s2 describe system.device.inventory  |  s2 watch system.device.inventory  |  s2 doctor",
    );
    assert_footer(
        "devices (empty)",
        &render_response(
            &engine
                .execute_str("this system.device.inventory where id = nope")
                .unwrap(),
        ),
        "next: s2 describe system.device.inventory  |  s2 watch system.device.inventory  |  s2 doctor",
    );

    let lan_resp = engine.execute_str("peer.inventory").unwrap();
    let first_lan_id = match &lan_resp {
        S2Response::QueryResult { rows, .. } => rows[0]["id"].as_str().unwrap().to_owned(),
        other => panic!("expected QueryResult for peer.inventory, got {other:?}"),
    };
    assert_footer(
        "lan (non-empty)",
        &render_response(&lan_resp),
        &format!(
            "next: s2 fleet/{first_lan_id} doctor  |  s2 fleet/all doctor  |  s2 watch system.peer.inventory"
        ),
    );
    assert_footer(
        "lan (empty)",
        &render_response(
            &engine
                .execute_str("peer.inventory where id = nonexistent")
                .unwrap(),
        ),
        "next: s2 fleet/all doctor  |  s2 watch system.peer.inventory",
    );

    // 8. snapshot (with and without saved_to)
    let snap = HostSnapshot {
        coverage: s2_spec::ObservationCoverage::from_sources(vec![
            s2_spec::SourceObservation::available(
                "system.process.inventory",
                "fixture",
                2,
                1000,
                None,
            ),
        ]),
        memory_sources: BTreeMap::new(),
        timestamp_ms: 1_700_000_000_000,
        hostname: "node-zero".into(),
        dram_used_mb: 12_288,
        vram_used_mb: 4_096,
        sockets: vec![],
        services: BTreeMap::new(),
        process_names: BTreeMap::new(),
        anomaly_keys: vec![],
    };
    assert_footer(
        "snapshot (saved_to Some)",
        &render_response(&S2Response::Snapshot {
            snapshot: snap.clone(),
            saved_to: Some("baseline.json".into()),
        }),
        "next: s2 diff baseline.json  |  s2 doctor  |  s2 watch system.service.inventory",
    );
    assert_footer(
        "snapshot (saved_to None)",
        &render_response(&S2Response::Snapshot {
            snapshot: snap.clone(),
            saved_to: None,
        }),
        "next: s2 doctor  |  s2 watch system.service.inventory",
    );

    // 9. diff (clean and drifted)
    let clean_diff = HostDiff::between(&snap, &snap).unwrap();
    assert_footer(
        "diff (clean)",
        &render_response(&S2Response::Diff(clean_diff)),
        "next: s2 doctor  |  s2 snapshot  |  s2 watch system.service.inventory",
    );
    let drifted_diff = HostDiff {
        baseline_hostname: "node-zero".into(),
        baseline_timestamp_ms: 1_000,
        current_timestamp_ms: 2_000,
        dram_delta_mb: 128,
        vram_delta_mb: 0,
        sockets_added: vec![],
        sockets_removed: vec![],
        services_changed: vec![ServiceDelta {
            id: "Spooler".into(),
            before: "down".into(),
            after: "up".into(),
        }],
        processes_added: vec![],
        processes_removed: vec![],
        anomalies_added: vec![],
        anomalies_removed: vec![],
        clean: false,
    };
    assert_footer(
        "diff (drifted)",
        &render_response(&S2Response::Diff(drifted_diff)),
        "next: s2 doctor  |  s2 snapshot  |  s2 watch system.service.inventory",
    );

    // 10. mutation (dry_run true and false)
    let dry_mut = render_response(
        &engine
            .execute_str("this service/Spooler plan restart")
            .unwrap(),
    );
    assert_footer(
        "mutation (dry_run)",
        &dry_mut,
        "next: s2 service/Spooler do restart  |  s2 watch service/Spooler",
    );
    let live_receipt = MutationReceipt {
        domain: "system.service.inventory".into(),
        entity_id: "Spooler".into(),
        verb: "restart".into(),
        dry_run: false,
        outcome: ReceiptOutcome::converged,
        converged: true,
        backend: "win32/scm".into(),
        elevation_required: true,
        pre_status: "down".into(),
        post_status: "up".into(),
        expected_status: "up".into(),
        elapsed_ms: 42,
        blast_radius_count: 0,
        blast_radius: vec![],
        impact: None,
        horizontal_routes: Vec::new(),
        message: "Restarted Spooler".into(),
        native_action: "sc.exe start Spooler".into(),
        inspect_native: "sc.exe qc Spooler".into(),
    };
    assert_footer(
        "mutation (live)",
        &render_response(&S2Response::Mutation(live_receipt)),
        "next: s2 service/Spooler  |  s2 watch service/Spooler  |  s2 doctor",
    );
}

#[test]
fn renders_namespace_blobs_subtrees_receipts_descriptors_and_unavailable_errors() {
    let engine = fixture_engine();

    // 1. Text blob (`s2 get clipboard.content`)
    let text_clip = render_response(&engine.execute_str("get clipboard.content").unwrap());
    assert!(text_clip.contains("system.clipboard"));
    assert!(text_clip.contains("text/plain;charset=utf-8"));
    assert!(text_clip.contains("S2 Semantic Substrate clipboard fixture"));
    assert!(!text_clip.contains('\x1b'));
    assert!(!text_clip.ends_with('\n'));
    assert_eq!(
        text_clip.lines().last(),
        Some("next: s2 get clipboard.formats  |  s2 get clipboard.content --raw")
    );

    // 2. Binary blob (`s2 get clipboard.content image/png`)
    let bin_clip = render_response(
        &engine
            .execute_str("get clipboard.content image/png")
            .unwrap(),
    );
    assert!(bin_clip.contains("image/png (4.0 KiB) — use --out <file> or --raw"));
    assert!(bin_clip.contains("bytes   : 4096"));
    assert!(bin_clip.contains("preview : <image/png, 4096 bytes>"));
    assert!(!bin_clip.contains('\x1b'));
    assert_eq!(
        bin_clip.lines().last(),
        Some("next: s2 get clipboard.content --out <file>  |  s2 get clipboard.formats")
    );

    // 3. Subtree (`s2 get audio`)
    let subtree = render_response(&engine.execute_str("get audio").unwrap());
    assert!(subtree.contains("system.audio (subtree"));
    assert!(!subtree.contains('\x1b'));
    assert_eq!(
        subtree.lines().last(),
        Some("next: s2 describe system.audio  |  s2 capability.inventory")
    );

    // 4. Namespace receipt (`s2 plan set audio.playback.volume 0.5`)
    let receipt = render_response(
        &engine
            .execute_str("plan set audio.playback.volume 0.5")
            .unwrap(),
    );
    assert!(receipt.contains("RECEIPT: system.audio.playback.volume set [PLAN]"));
    assert!(receipt.contains("planned_dry_run"));
    assert!(!receipt.contains('\x1b'));
    assert_eq!(
        receipt.lines().last(),
        Some(
            "next: use do for actions or set for assignments  |  s2 get system.audio.playback.volume  |  s2 describe system.audio.playback.volume"
        )
    );

    // 5. Describe namespace (`s2 describe audio.playback.inventory`)
    let desc = render_response(
        &engine
            .execute_str("describe audio.playback.inventory")
            .unwrap(),
    );
    assert!(
        desc.contains("RESOURCE: playback.inventory (canonical: system.audio.playback.inventory)")
    );
    assert!(desc.contains("FIELDS ("));
    assert!(desc.contains("volume"));
    assert!(!desc.contains('\x1b'));
    assert!(desc.lines().last().unwrap().starts_with("next: "));

    // 6. CapabilityUnavailable error prints error + available siblings + actionable hint
    let unavail = S2Error::CapabilityUnavailable {
        namespace: "system.audio.eq".into(),
        host: "node-zero".into(),
        reason: "equalizer control is not exposed by this host".into(),
        siblings: vec![
            "system.audio.playback.volume".into(),
            "system.audio.playback.muted".into(),
        ],
    };
    let rendered_err = render_error(&unavail, false, false);
    assert!(
        rendered_err.contains("error: capability `system.audio.eq` unavailable on `node-zero`")
    );
    assert!(
        rendered_err.contains(
            "available siblings: system.audio.playback.volume, system.audio.playback.muted"
        )
    );
    assert!(rendered_err.contains("hint : inspect a sibling with `s2 describe system.audio.playback.volume` or run `s2 capability.inventory`"));
    assert!(!rendered_err.contains('\x1b'));
}

#[test]
fn renders_display_blob_encoder_and_binary_wire_summary() {
    use s2_spec::{NamespaceAccess, NamespaceKind, NamespaceSensitivity};

    let jpeg_report = NamespaceReadReport {
        namespace: "system.display.preview".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: "win32/gdi".into(),
        value: NamespaceValue::Blob {
            mime: "image/jpeg".into(),
            bytes: 2048,
            text: None,
            preview: "image/jpeg 320x180 (rgb, 2048 B, win32/wic-jpeg)".into(),
            raw_bytes: vec![0xFF, 0xD8, 0xFF, 0xD9],
        },
    };
    let rendered = render_response(&S2Response::NamespaceRead(jpeg_report));
    assert!(rendered.contains("mime    : image/jpeg (2.0 KiB)"));
    assert!(rendered.contains("encoder : win32/wic-jpeg"));
    assert!(!rendered.contains('\x1b'));
    assert!(!rendered.ends_with('\n'));
    assert_eq!(
        rendered.lines().last(),
        Some(
            "next: s2 get system.display.preview --out preview.jpg  |  s2 get system.display.preview --raw  |  s2 describe system.display.preview"
        )
    );

    let cap_report = NamespaceReadReport {
        namespace: "system.display/mon-2.capture".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: "win32/gdi".into(),
        value: NamespaceValue::Blob {
            mime: "image/png".into(),
            bytes: 4096,
            text: None,
            preview: "image/png 640x360 (rgb, 4096 B, windows/wic-png)".into(),
            raw_bytes: vec![0x89, b'P', b'N', b'G'],
        },
    };
    let cap_rendered = render_response(&S2Response::NamespaceRead(cap_report));
    assert!(cap_rendered.contains("--out capture-mon-2.png"));

    let summary = render_binary_wire_summary(
        "system.process.inventory",
        "application/x-protobuf",
        5,
        412,
        "pb",
    );
    assert!(
        summary.contains("BINARY WIRE OUTPUT: system.process.inventory (application/x-protobuf)")
    );
    assert!(summary.contains("rows  : 5"));
    assert!(summary.contains("bytes : 412 B (412 B)"));
    assert!(!summary.contains('\x1b'));
    assert!(!summary.ends_with('\n'));
    assert_eq!(
        summary.lines().last(),
        Some(
            "next: s2 system.process.inventory ... --out system_process_inventory.pb  |  s2 system.process.inventory ... --raw"
        )
    );
}

#[test]
fn renders_help_and_watch_summary_for_media_pipelines() {
    let engine = fixture_engine();

    let help = render_response(&engine.execute_str("help").unwrap());
    assert!(help.contains("as wav"), "help missing `as wav`:\n{help}");
    assert!(help.contains("as mp4"), "help missing `as mp4`:\n{help}");
    assert!(
        help.contains("display.capture + playback.samples as mp4"),
        "help:\n{help}"
    );

    let wav_resp = engine
        .execute_str("watch playback.samples take 2 within 1s as wav")
        .unwrap();
    let wav_summary = render_response(&wav_resp);
    assert_eq!(
        wav_summary,
        "WATCH PIPELINE: playback.samples (as: audio/wav, take: 2, within: 1000ms)"
    );

    let av_resp = engine
        .execute_str("watch display.capture + playback.samples within 5s as mp4")
        .unwrap();
    let av_summary = render_response(&av_resp);
    assert_eq!(
        av_summary,
        "WATCH PIPELINE: display.capture + playback.samples (as: video/mp4, within: 5000ms)"
    );
}

#[test]
fn s2_04_renders_fleet_failure_kind_skip_reason_and_global_aggregation() {
    let resp = S2Response::FleetResult {
        target: "all".into(),
        scope: FleetOrderScope::Global,
        queried_hosts: vec!["gpu-rig-01".into(), "timeout-box".into()],
        skipped_hosts: vec!["cpu-only".into()],
        failures: vec![FleetHostFailure {
            host: "timeout-box".into(),
            kind: s2_spec::FleetFailureKind::Timeout,
            error: "read timed out".into(),
        }],
        results: vec![FleetHostResponse {
            local_read: false,
            host: "gpu-rig-01".into(),
            response: S2Response::ScalarCount {
                domain: "system.compute.memory.inventory".into(),
                count: 2,
            },
        }],
        peer_outcomes: vec![
            FleetPeerOutcome {
                host: "gpu-rig-01".into(),
                status: FleetPeerStatus::Queried,
                skip_reason: None,
                failure_kind: None,
                error: None,
                row_count: Some(2),
            },
            FleetPeerOutcome {
                host: "cpu-only".into(),
                status: FleetPeerStatus::SkippedByCapability,
                skip_reason: Some("confirmed no dedicated VRAM".into()),
                failure_kind: None,
                error: None,
                row_count: None,
            },
            FleetPeerOutcome {
                host: "timeout-box".into(),
                status: FleetPeerStatus::Failed,
                skip_reason: None,
                failure_kind: Some(s2_spec::FleetFailureKind::Timeout),
                error: Some("read timed out".into()),
                row_count: None,
            },
        ],
        aggregation: Some(FleetAggregation {
            scope: FleetOrderScope::Global,
            total_rows: 2,
            returned_rows: 2,
            count: Some(2),
            exists: None,
            rows: Vec::new(),
        }),
    };

    let text = render_response(&resp);
    assert!(text.contains("scope   : global"), "text:\n{text}");
    assert!(
        text.contains("- cpu-only: confirmed no dedicated VRAM"),
        "text:\n{text}"
    );
    assert!(
        text.contains("GLOBAL AGGREGATION (scope=global"),
        "text:\n{text}"
    );
    assert!(text.contains("count  : 2"), "text:\n{text}");
    assert!(
        text.contains("- timeout-box: read timed out [timeout]"),
        "text:\n{text}"
    );
}

#[test]
fn descriptions_show_the_catalog_spelling_and_canonical_path() {
    let engine = fixture_engine();
    for name in [
        "playback.volume",
        "battery.inventory",
        "memory.inventory",
        "socket.inventory",
        "recording.inventory",
        "hostname",
    ] {
        let path = s2_spec::Catalog::resolve_path(name).unwrap().path;
        let description =
            render_response(&engine.execute_str(&format!("describe {name}")).unwrap());
        assert!(
            description.contains(&format!("{name} (canonical: {path})")),
            "{description}"
        );
    }
}
