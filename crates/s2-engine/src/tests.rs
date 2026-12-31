use super::*;
#[cfg(feature = "fleet")]
use crate::context::finish_wire_query;
use futures_util::StreamExt;
#[cfg(feature = "fleet")]
use s2_spec::{Archetype, DEFAULT_FLEET_MAX_CONCURRENCY, FleetPeerStatus, ResourceWireQuery};
use s2_spec::{
    BusFamily, DeviceClass, DeviceExport, DeviceRecord, KoiRouteInfo, MemoryPool, MetricSample,
    PortForm, ProcessRecord, RawDeviceAtom, RawServiceAtom, ReceiptOutcome, ServiceExposure,
    ServiceKind, ServiceRecord, ServiceRecoveryAction, ServiceStartMode, ServiceStatus,
    SocketBinding, StorageVolume, StreamEventKind,
};
use serde_json::json;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn fixture_engine() -> Arc<S2Engine> {
    Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)))
}

#[test]
fn cold_discovery_help_describe_and_ask() {
    let engine = fixture_engine();

    // help (empty, help, --help, -h)
    for cmd in ["", "help", "--help", "-h"] {
        let resp = engine.execute_str(cmd).unwrap();
        match resp {
            S2Response::Help(guide) => {
                assert_eq!(guide.name, "s2");
                assert!(
                    guide
                        .domains
                        .contains(&"system.service.inventory".to_owned())
                );
                assert!(guide.operators.contains(&"ge".to_owned()));
            }
            other => panic!("expected Help for `{cmd}`, got {other:?}"),
        }
    }

    // describe overview
    let resp = engine.execute_str("describe").unwrap();
    match resp {
        S2Response::DescribeOverview(ov) => {
            assert_eq!(ov.adapter, "fixture/windows-sim");
            assert!(ov.domains.len() >= 9);
        }
        other => panic!("expected DescribeOverview, got {other:?}"),
    }

    // describe devices
    let resp = engine
        .execute_str("describe system.device.inventory")
        .unwrap();
    match resp {
        S2Response::DescribeDomain(desc) => {
            assert_eq!(desc.domain, "system.device.inventory");
            assert!(desc.fields.iter().any(|f| f.name == "port.connector"));
            assert!(desc.fields.iter().any(|f| f.name == "bus.bottlenecked"));
        }
        other => panic!("expected DescribeDomain(devices), got {other:?}"),
    }

    // Core service schema and suffix form
    for cmd in [
        "describe service.inventory",
        "this describe system.service.inventory",
        "system.service.inventory describe",
    ] {
        let resp = engine.execute_str(cmd).unwrap();
        match resp {
            S2Response::DescribeDomain(desc) => {
                assert_eq!(desc.domain, "system.service.inventory");
                assert_eq!(desc.verbs.len(), 5);
                assert!(
                    desc.sub_collections
                        .iter()
                        .any(|s| s.name == "dependencies")
                );
            }
            other => panic!("expected DescribeDomain(services) for `{cmd}`, got {other:?}"),
        }
    }

    // ask "gpu vram"
    let resp = engine.execute_str(r#"ask "gpu vram""#).unwrap();
    match resp {
        S2Response::Ask(ask) => {
            assert!(ask.cold_inert);
            assert!(!ask.matches.is_empty());
            assert_eq!(
                ask.matches[0].cli,
                "s2 system.compute.memory.inventory where medium=vram"
            );
            assert_eq!(
                ask.matches[0].web,
                "GET /api/v1/s2?c=system.compute.memory.inventory%20where%20medium=vram"
            );
        }
        other => panic!("expected Ask response, got {other:?}"),
    }
}

#[test]
fn response_wire_entry_points_agree() {
    let engine = fixture_engine();
    for cmd in [
        "this",
        "card",
        "doctor",
        "snapshot",
        "describe audio.playback.volume",
        "get audio.playback.volume",
        "get power",
        "service.inventory take 2",
        "get power then this",
    ] {
        let response = engine.execute_str(cmd).expect(cmd);
        let bytes = response.json_bytes().unwrap();
        assert_eq!(bytes, response.json_text(false).unwrap().as_bytes());
        for wire in [bytes, response.json_text(true).unwrap().into_bytes()] {
            assert_eq!(S2Response::from_json(&wire).expect(cmd), response, "{cmd}");
        }
    }
}

#[test]
fn tagged_peer_numbers_survive_json_bytes_and_fleet_nesting() {
    let engine = fixture_engine();
    let mut response = engine.execute_str("this").unwrap();
    let S2Response::HostRollup(host) = &mut response else {
        panic!()
    };
    host.cpu_usage_ratio = 0.115;
    host.dram_usage_ratio = 0.388;
    host.storage_total_gb = 2816.0;
    host.storage_available_gb = 912.875;
    // Decode the actual JSON bytes. Going through a Value first can mask
    // how Serde buffers numbers for an internally tagged response.
    let bytes = serde_json::to_vec(&response).unwrap();
    let direct: HostRollup = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(direct.cpu_usage_ratio, 0.115);
    let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(wire["cpu_usage_ratio"].as_f64(), Some(0.115));
    assert_eq!(
        serde_json::from_slice::<S2Response>(&bytes).unwrap(),
        response
    );
    let mut value = serde_json::to_value(&response).unwrap();
    for bad in [
        json!({"value": 0.25}),
        json!("0.25"),
        json!(true),
        json!(null),
    ] {
        value["cpu_usage_ratio"] = bad;
        assert!(
            serde_json::from_slice::<S2Response>(&serde_json::to_vec(&value).unwrap()).is_err()
        );
    }
    value["cpu_usage_ratio"] = json!(0);
    let integer =
        serde_json::from_slice::<S2Response>(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(matches!(integer, S2Response::HostRollup(h) if h.cpu_usage_ratio == 0.0));
    let fleet = S2Response::FleetResult {
        target: "fleet/all".into(),
        scope: Default::default(),
        queried_hosts: vec!["peer".into()],
        skipped_hosts: vec![],
        failures: vec![],
        results: vec![FleetHostResponse {
            local_read: false,
            host: "peer".into(),
            response,
        }],
        peer_outcomes: vec![],
        aggregation: None,
    };
    assert_eq!(
        serde_json::from_slice::<S2Response>(&serde_json::to_vec(&fleet).unwrap()).unwrap(),
        fleet
    );
}

#[test]
fn tagged_peer_numbers_in_ask() {
    let mut ask = fixture_engine().ask("gpu vram");
    ask.matches[0].score = 0.875;
    let response = S2Response::Ask(ask);
    assert_eq!(
        serde_json::from_slice::<S2Response>(&serde_json::to_vec(&response).unwrap()).unwrap(),
        response
    );
}

#[cfg(feature = "fleet")]
#[test]
fn tagged_peer_numbers_in_recommendation() {
    let mut report = fixture_engine()
        .recommend_workload_at(
            "this",
            WorkloadSpec::for_profile(WorkloadProfile::Inference),
            1_750_000_000_000,
        )
        .unwrap();
    report.candidates[0].thermal = Some(s2_spec::ThermalPressure {
        component: "gpu".into(),
        state: "warm".into(),
        temperature_c: 75.5,
        headroom_c: Some(8.75),
    });
    report.candidates[0].power = Some(
        serde_json::from_value(json!({
            "workload": "clear", "workload_reason": "ok", "observed_at_ms": 1,
            "battery_watts": -12.5, "gpu_temperature_c": 75.5, "energy_wh": null
        }))
        .unwrap(),
    );
    let response = S2Response::WorkloadRecommendation(report);
    assert_eq!(
        serde_json::from_slice::<S2Response>(&serde_json::to_vec(&response).unwrap()).unwrap(),
        response
    );
}

#[test]
fn managed_runtime_failure_is_a_clause_failure_before_dependent_actions() {
    let engine =
        fixture_engine().with_substrate_reader(|_| Err(S2Error::Adapter("offline".into())));
    let S2Response::Batch { results, .. } = engine
        .execute_str("session plan lock then get substrate then session plan lock")
        .unwrap()
    else {
        panic!()
    };
    assert!(matches!(
        results.as_slice(),
        [
            S2Response::NamespaceReceipt(_),
            S2Response::ClauseFailure { index: 1, .. }
        ]
    ));
}

#[test]
fn host_rollup_and_doctor_anomalies() {
    let engine = fixture_engine();

    match engine.execute_str("this").unwrap() {
        S2Response::HostRollup(r) => {
            assert_eq!(r.hostname, "node-zero");
            assert_eq!(r.dram_total_mb, 65_536);
            assert_eq!(r.vram_total_mb, 24_576);
            assert_eq!(r.services_up, 3);
            assert_eq!(r.services_total, 4);
            assert!(r.anomaly_count >= 4);
        }
        other => panic!("expected HostRollup, got {other:?}"),
    }

    match engine.execute_str("this doctor").unwrap() {
        S2Response::Doctor(report) => {
            assert_eq!(report.health, s2_spec::CardHealth::Attention);
            assert!(!report.is_healthy());
            assert!(report.coverage.is_complete());
            assert!(report.anomaly_count >= 4);
            assert!(
                report
                    .findings
                    .iter()
                    .any(|f| f.code == "DEVICE_LINK_FULL_SPEED")
            );
            assert!(
                report
                    .findings
                    .iter()
                    .any(|f| f.code == "SERVICE_NOT_CRASHED")
            );
            assert!(
                report
                    .findings
                    .iter()
                    .any(|f| f.code == "SENSITIVE_PORT_EXPOSURE")
            );
        }
        other => panic!("expected Doctor, got {other:?}"),
    }
}

#[test]
fn shell_native_linq_queries_across_domains() {
    let engine = fixture_engine();

    // 1. Memory having pools + enum + ge operator
    match engine
        .execute_str(
            "this system.compute.memory.inventory where medium=vram and available_mb ge 6144",
        )
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.compute.memory.inventory");
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "vram-gpu-0");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 2. Devices nested path + hyphenated enum coercion (`usb-c` -> `usb_c`) + bare boolean field
    match engine
        .execute_str("this system.device.inventory where port.connector=usb-c and bus.bottlenecked")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.device.inventory");
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "usb-ssd-1");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 2b. Leaf suffix field resolution (`connector=USB_C` and `bottlenecked`)
    match engine
        .execute_str("this system.device.inventory where connector=USB_C and bottlenecked")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "usb-ssd-1");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 3. Devices cross-domain `having exports where domain=memory`
    match engine
        .execute_str("this system.device.inventory having exports where domain=memory")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.device.inventory");
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "gpu-0");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 4. Services filter + orderby + select
    match engine
        .execute_str(
            "this system.service.inventory where status=up orderby id asc select id,category,description",
        )
        .unwrap()
    {
        S2Response::QueryResult {
            domain, count, rows, ..
        } => {
            assert_eq!(domain, "system.service.inventory");
            assert_eq!(count, 3);
            assert_eq!(rows[0]["id"], "Dhcp");
            assert_eq!(rows[1]["id"], "EventLog");
            assert_eq!(rows[2]["id"], "RpcSs");
            assert_eq!(rows[0].as_object().unwrap().len(), 3);
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // Slash selectors return a single bound instance.
    match engine.execute_str("this service/EventLog").unwrap() {
        S2Response::NamespaceRead(NamespaceReadReport {
            value: NamespaceValue::Subtree { entries },
            ..
        }) => assert_eq!(entries["id"], "EventLog"),
        other => panic!("expected service, got {other:?}"),
    }

    // 6. Scalar count & exists
    match engine
        .execute_str("this system.service.inventory where status=up count")
        .unwrap()
    {
        S2Response::ScalarCount { domain, count } => {
            assert_eq!(domain, "system.service.inventory");
            assert_eq!(count, 3);
        }
        other => panic!("expected ScalarCount, got {other:?}"),
    }

    match engine
        .execute_str("this system.device.inventory where bus.bottlenecked exists")
        .unwrap()
    {
        S2Response::ScalarExists { domain, exists } => {
            assert_eq!(domain, "system.device.inventory");
            assert!(exists);
        }
        other => panic!("expected ScalarExists, got {other:?}"),
    }

    // 7. Process `pid` alias -> `id`
    match engine
        .execute_str("this system.process.inventory where pid=4242 select pid,name")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["name"], "s2.exe");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }
}

#[test]
fn service_plan_key_spellings_and_then_watch_gating() {
    let engine = fixture_engine();

    // Slash keys are the short spelling.
    match engine
        .execute_str("this service/Spooler plan restart")
        .unwrap()
    {
        S2Response::Mutation(r) => {
            assert_eq!(r.entity_id, "Spooler");
            assert_eq!(r.verb, "restart");
            assert!(r.dry_run);
            assert_eq!(r.outcome, ReceiptOutcome::planned_dry_run);
            assert_eq!(
                r.native_action,
                "sc.exe stop Spooler && sc.exe start Spooler"
            );
            assert_eq!(r.inspect_native, "sc.exe qc Spooler");
        }
        other => panic!("expected Mutation, got {other:?}"),
    }

    // `start` and `stop` native_action formatting
    match engine
        .execute_str("this service/Spooler plan start")
        .unwrap()
    {
        S2Response::Mutation(r) => {
            assert_eq!(r.native_action, "sc.exe start Spooler");
            assert_eq!(r.inspect_native, "sc.exe qc Spooler");
        }
        other => panic!("expected Mutation, got {other:?}"),
    }
    match engine
        .execute_str("this service/Spooler plan stop")
        .unwrap()
    {
        S2Response::Mutation(r) => {
            assert_eq!(r.native_action, "sc.exe stop Spooler");
            assert_eq!(r.inspect_native, "sc.exe qc Spooler");
        }
        other => panic!("expected Mutation, got {other:?}"),
    }

    // Bracket keys address the same service.
    match engine
        .execute_str("this service[Spooler] plan restart")
        .unwrap()
    {
        S2Response::Mutation(r) => {
            assert_eq!(r.entity_id, "Spooler");
            assert_eq!(r.verb, "restart");
            assert!(r.dry_run);
            assert_eq!(r.outcome, ReceiptOutcome::planned_dry_run);
        }
        other => panic!("expected Mutation, got {other:?}"),
    }

    // `service/<id> plan <verb> then watch ...` skips WatchRequired when dry_run
    match engine
        .execute_str(
            "this service/Spooler plan restart then watch service/Spooler where status=up within 5s",
        )
        .unwrap()
    {
        S2Response::Batch { mode, results } => {
            assert_eq!(mode, BatchMode::Sequential);
            assert_eq!(results.len(), 1);
            assert!(matches!(results[0], S2Response::Mutation(_)));
        }
        other => panic!("expected sequential Batch, got {other:?}"),
    }
}

#[test]
fn helpful_enum_and_unknown_field_errors() {
    let engine = fixture_engine();

    let err = engine
        .execute_str("this system.service.inventory where status=running")
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("up | down"),
        "expected enum variants in error, got: {msg}"
    );

    let err2 = engine
        .execute_str("this system.service.inventory where nonexistent_col=1")
        .unwrap_err();
    let msg2 = err2.to_string();
    assert!(
        msg2.contains("display_name") && msg2.contains("category"),
        "expected valid fields in error, got: {msg2}"
    );
}

#[test]
fn concurrent_also_batch_and_direct_wire_query() {
    let engine = fixture_engine();

    match engine
        .execute_str("this memory.inventory also storage.volume.inventory")
        .unwrap()
    {
        S2Response::Batch { mode, results } => {
            assert_eq!(mode, BatchMode::Concurrent);
            assert_eq!(results.len(), 2);
            assert!(matches!(
                &results[0],
                S2Response::QueryResult { domain, .. } if domain == "system.compute.memory.inventory"
            ));
            assert!(matches!(
                &results[1],
                S2Response::QueryResult { domain, .. } if domain == "system.storage.volume.inventory"
            ));
        }
        other => panic!("expected concurrent Batch, got {other:?}"),
    }

    // Direct JSON WireQuery execution
    let wq = WireQuery::try_from(json!({
        "filter": { "field": "status", "op": "eq", "value": "up" },
        "order_by": [{ "field": "id", "dir": "desc" }],
        "select": ["id", "status"]
    }))
    .unwrap();

    match engine
        .execute_wire_query(ResourcePath::SERVICE_INVENTORY, wq, None)
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.service.inventory");
            assert_eq!(count, 3);
            assert_eq!(rows[0]["id"], "RpcSs");
            assert_eq!(rows[1]["id"], "EventLog");
            assert_eq!(rows[2]["id"], "Dhcp");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }
}

#[tokio::test]
async fn watch_stream_emits_bounded_snapshots_and_honors_within() {
    let engine = fixture_engine();

    let cmd = parse_command_str(
        "this watch system.service.inventory where status=up take 2 within 2s every 50ms",
    )
    .unwrap();
    let spec = match cmd {
        S2Command::Watch(s) => s,
        other => panic!("expected Watch command, got {other:?}"),
    };

    let events: Vec<_> = engine
        .watch(spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();

    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.event == StreamEventKind::snapshot));
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[1].seq, 2);

    // `within` terminates cleanly even when `take` exceeds matching rows
    let spec_short = WatchSpec {
        temporal: None,
        domain: ResourcePath::COMPUTE_MEMORY_INVENTORY,
        point_key: None,
        wire_query: WireQuery::default(),
        take: Some(10),
        within: Some(Duration::from_millis(80)),
        interval: Duration::from_millis(25),
        no_initial: false,
        spectrum: None,
        display: None,
        namespace: None,
        console: None,
        #[cfg(feature = "media")]
        pipeline: None,
        output_format: None,
    };
    let mem_events: Vec<_> = engine
        .watch(spec_short)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(mem_events.len(), 3);
    assert!(
        mem_events
            .iter()
            .all(|e| e.event == StreamEventKind::snapshot)
    );
}

/// Stateful mock adapter verifying live `changed` delta detection & `changed_fields`.
struct FlappingServiceAdapter {
    polls: AtomicUsize,
}

impl HostAdapter for FlappingServiceAdapter {
    fn info(&self) -> AdapterInfo {
        FixtureAdapter.info()
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        FixtureAdapter.host_facts()
    }
}

impl ComputeAdapter for FlappingServiceAdapter {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        FixtureAdapter.memory_pools()
    }
}

impl StorageAdapter for FlappingServiceAdapter {
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        FixtureAdapter.storage_volumes()
    }
}

impl DeviceAdapter for FlappingServiceAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        FixtureAdapter.devices()
    }
}

impl RuntimeAdapter for FlappingServiceAdapter {
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let tick = self.polls.fetch_add(1, Ordering::SeqCst);
        let status = if tick == 0 {
            ServiceStatus::down
        } else {
            ServiceStatus::up
        };
        let pid = if tick == 0 { None } else { Some(9001) };
        let rec = ServiceRecord::from_atom(RawServiceAtom {
            id: "Spooler".into(),
            display_name: "Print Spooler".into(),
            description: "Spools print jobs.".into(),
            status,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::own_process,
            pid,
            can_stop: status == ServiceStatus::up,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: 1,
            dependents_running: 0,
            working_set_mb: if status == ServiceStatus::up { 12 } else { 0 },
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: "spoolsv.exe".into(),
            account: "LocalSystem".into(),
            caller_elevated: true,
        });
        if let Some(k) = point_key
            && !rec.id.eq_ignore_ascii_case(k)
        {
            return Ok(Vec::new());
        }
        Ok(vec![rec])
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        FixtureAdapter.processes()
    }

    fn service_operation(
        &self,
        svc: &s2_spec::ServiceRecord,
        verb: s2_spec::ServiceVerb,
    ) -> Result<crate::adapter::ServiceOperation, S2Error> {
        FixtureAdapter.service_operation(svc, verb)
    }
    fn dispatch_service(
        &self,
        _: &s2_spec::ServiceRecord,
        _: s2_spec::ServiceVerb,
    ) -> crate::adapter::ServiceDispatch {
        Ok(crate::adapter::ServiceObservation::Poll)
    }

    fn wait_service_event(&self, _timeout: Duration) -> bool {
        true
    }
}

impl NetworkAdapter for FlappingServiceAdapter {
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        FixtureAdapter.sockets()
    }
}

impl PowerAdapter for FlappingServiceAdapter {}

impl PackagesAdapter for FlappingServiceAdapter {}

impl DesktopAdapter for FlappingServiceAdapter {}

impl MetaAdapter for FlappingServiceAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        FixtureAdapter.metrics()
    }
}

#[cfg(feature = "media")]
impl crate::adapter::MediaAdapter for FlappingServiceAdapter {
    fn media_host(&self) -> String {
        self.info().adapter_id
    }
}

#[tokio::test]
async fn watch_stream_detects_changed_fields_and_mutate_then_watch_converges() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FlappingServiceAdapter {
        polls: AtomicUsize::new(0),
    })));

    // Non-dry-run elevated mutation followed by convergence watch produces Mutation + WatchRequired
    let resp = engine
        .execute_str(
            "this service/Spooler do restart then watch service/Spooler where status=up within 2s every 20ms",
        )
        .unwrap();
    match resp {
        S2Response::Batch { mode, results } => {
            assert_eq!(mode, BatchMode::Sequential);
            assert_eq!(results.len(), 2);
            assert!(matches!(results[0], S2Response::Mutation(_)));
            assert!(matches!(results[1], S2Response::WatchRequired(_)));
        }
        other => panic!("expected Batch with Mutation + WatchRequired, got {other:?}"),
    }

    // Begin a separate replay. Inspection and convergence consumed the first transition.
    let engine = Arc::new(S2Engine::isolated(Arc::new(FlappingServiceAdapter {
        polls: AtomicUsize::new(0),
    })));
    // Watch with no_initial detects exact changed_fields when status transitions down -> up
    let spec = WatchSpec {
        temporal: None,
        domain: ResourcePath::SERVICE_INVENTORY,
        point_key: Some("Spooler".into()),
        wire_query: WireQuery::default(),
        take: Some(1),
        within: Some(Duration::from_secs(2)),
        interval: Duration::from_millis(20),
        no_initial: true,
        spectrum: None,
        display: None,
        namespace: None,
        console: None,
        #[cfg(feature = "media")]
        pipeline: None,
        output_format: None,
    };
    let events: Vec<_> = engine
        .watch(spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, StreamEventKind::changed);
    assert_eq!(events[0].key, "Spooler");
    assert!(events[0].changed_fields.contains(&"status".to_owned()));
    assert!(events[0].changed_fields.contains(&"pid".to_owned()));
}

#[test]
fn where_precedence_parens_string_ops_in_null_and_json_roundtrip() {
    let engine = fixture_engine();

    // Precedence: `or` < `and` < `not` + parens + `in` + `contains` + `isnull`
    match engine
        .execute_str(
            "this system.service.inventory where (id=EventLog or id=Dhcp) and not crashed and description contains log",
        )
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "EventLog");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    match engine
        .execute_str("this system.service.inventory where status in up,down and pid isnull")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "Spooler");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    match engine
        .execute_str("this system.service.inventory where display_name startswith windows and id endswith log")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "EventLog");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // Suffix watch form `[this] <domain> watch ...` & duration parsing & `changes_only` alias
    match parse_command_str(
        "this system.service.inventory watch where status=up select status,pid take 2 within 1m every 500ms changes_only",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => {
            assert_eq!(spec.domain, ResourcePath::SERVICE_INVENTORY);
            assert_eq!(spec.take, Some(2));
            assert_eq!(spec.within, Some(Duration::from_secs(60)));
            assert_eq!(spec.interval, Duration::from_millis(500));
            assert!(spec.no_initial);
            assert_eq!(
                spec.wire_query.select,
                Some(vec!["status".to_owned(), "pid".to_owned()])
            );
        }
        other => panic!("expected Watch, got {other:?}"),
    }
    match parse_command_str("this watch system.service.inventory changes_only take 1").unwrap() {
        S2Command::Watch(spec) => {
            assert!(spec.point_key.is_none());
            assert!(spec.no_initial);
            assert_eq!(spec.take, Some(1));
        }
        other => panic!("expected Watch, got {other:?}"),
    }

    // S2Response JSON tagging & round-trip check
    let resp = engine
        .execute_str("this system.service.inventory where status=up take 1")
        .unwrap();
    let val = serde_json::to_value(&resp).unwrap();
    assert_eq!(val["kind"], "query_result");
    let roundtrip: S2Response = serde_json::from_value(val).unwrap();
    assert_eq!(roundtrip, resp);
}

#[tokio::test]
async fn watch_with_select_excluding_id_still_keys_rows() {
    let engine = fixture_engine();
    let cmd = parse_command_str(
        "this watch system.service.inventory where status=up select status,pid take 2 within 2s",
    )
    .unwrap();
    let S2Command::Watch(spec) = cmd else {
        panic!("expected Watch");
    };
    let events: Vec<_> = engine
        .watch(spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(events.len(), 2);
    assert!(!events[0].key.is_empty());
    assert!(events[0].row.get("id").is_none());
    assert!(events[0].row.get("status").is_some());
}

#[test]
fn services_having_dependencies_enable_disable_blast_radius_and_enriched_doctor() {
    let engine = fixture_engine();

    // 1. `system.service.inventory having dependencies where target=RpcSs` matches Dhcp + Spooler
    match engine
        .execute_str(
            "this system.service.inventory having dependencies where target=RpcSs orderby id asc",
        )
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.service.inventory");
            assert_eq!(count, 2);
            assert_eq!(rows[0]["id"], "Dhcp");
            assert_eq!(rows[1]["id"], "Spooler");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 1b. Combining `having dependencies` with outer `where status=up` and `service` alias
    match engine
        .execute_str(
            "this system.service.inventory having dependencies where target=RpcSs where status=up",
        )
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "Dhcp");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }
    match engine
        .execute_str("this system.service.inventory having dependencies where service=Spooler")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "Spooler");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 2. `enable` and `disable` previews + `blast_radius` on RpcSs
    match engine
        .execute_str("this service/RpcSs plan disable")
        .unwrap()
    {
        S2Response::Mutation(r) => {
            assert_eq!(r.entity_id, "RpcSs");
            assert_eq!(r.verb, "disable");
            assert!(r.dry_run);
            assert_eq!(r.pre_status, "auto");
            assert_eq!(r.expected_status, "disabled");
            assert_eq!(r.native_action, "sc.exe config RpcSs start= disabled");
            assert_eq!(r.blast_radius_count, 2);
            assert_eq!(
                r.blast_radius,
                vec!["Dhcp".to_owned(), "Spooler".to_owned()]
            );
            let impact = r.impact.as_ref().expect("service impact plan");
            assert_eq!(impact.coverage, s2_spec::CoverageState::Available);
            assert!(impact.immediate_confirmed.is_empty());
            assert_eq!(
                impact.next_boot_confirmed,
                vec!["Dhcp".to_owned(), "Spooler".to_owned()]
            );
            assert!(r.message.contains("Dhcp"));
            assert!(r.message.contains("Spooler"));
        }
        other => panic!("expected Mutation, got {other:?}"),
    }
    match engine
        .execute_str("this service/Spooler plan enable")
        .unwrap()
    {
        S2Response::Mutation(r) => {
            assert_eq!(r.entity_id, "Spooler");
            assert_eq!(r.verb, "enable");
            assert!(r.dry_run);
            assert_eq!(r.expected_status, "auto");
            assert_eq!(r.native_action, "sc.exe config Spooler start= auto");
            assert_eq!(r.blast_radius_count, 0);
            assert!(r.blast_radius.is_empty());
        }
        other => panic!("expected Mutation, got {other:?}"),
    }
    match engine.execute_str("this service/RpcSs plan stop").unwrap() {
        S2Response::Mutation(r) => {
            assert_eq!(r.blast_radius_count, 1);
            assert_eq!(r.blast_radius, vec!["Dhcp".to_owned()]);
            let impact = r.impact.as_ref().expect("service impact plan");
            assert_eq!(impact.coverage, s2_spec::CoverageState::Available);
            assert_eq!(impact.immediate_confirmed, vec!["Dhcp".to_owned()]);
            assert!(impact.next_boot_confirmed.is_empty());
        }
        other => panic!("expected Mutation, got {other:?}"),
    }

    // 3. Devices topology parent_id + net-0 bottleneck + storage exports
    match engine
        .execute_str("this system.device.inventory where parent_id=disk-ctrl-0")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "disk-1");
            assert_eq!(rows[0]["link_detail"], "PCIe Gen4 x4");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }
    match engine
        .execute_str("this system.device.inventory where bus.bottlenecked orderby id asc")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 2);
            assert_eq!(rows[0]["id"], "net-0");
            assert_eq!(rows[0]["link_detail"], "1000 / 2500 Mbps");
            assert_eq!(rows[1]["id"], "usb-ssd-1");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 4. Enriched `evaluate_doctor` includes problem_reason, link_detail, and exit_code_meaning
    let degraded_dev = DeviceRecord::from_atom(RawDeviceAtom {
        id: "bad-dev-0".into(),
        parent_id: None,
        name: "Faulty Thunderbolt Dock".into(),
        class: DeviceClass::usb,
        vendor: "Acme".into(),
        bus_family: BusFamily::usb,
        port_form: PortForm::type_c,
        present_driver: false,
        problem_code: 43,
        speed_mbps: Some(480),
        max_mbps: Some(10_000),
        link_detail: Some("USB 2.0 (480 / 10000 Mbps)".into()),
        vram_mb: None,
        driver_service: None,
        driver_version: None,
        driver_date: None,
        export_target: None,
        native_instance_id: "USB\\VID_0000".into(),
    });
    let svcs = FixtureAdapter.services(None).unwrap();
    let report = evaluate_doctor("node-zero", &[], &[], &[degraded_dev], &[], &svcs);

    let driver_finding = report
        .findings
        .iter()
        .find(|f| f.code == "DEVICE_DRIVER_HEALTHY")
        .expect("expected DEVICE_DRIVER_HEALTHY finding");
    assert!(
        driver_finding
            .summary
            .contains("CM_PROB_FAILED_POST_START: Device reported problems and was stopped"),
        "unexpected summary: {}",
        driver_finding.summary
    );

    let link_finding = report
        .findings
        .iter()
        .find(|f| f.code == "DEVICE_LINK_FULL_SPEED")
        .expect("expected DEVICE_LINK_FULL_SPEED finding");
    assert!(
        link_finding.summary.contains("USB 2.0 (480 / 10000 Mbps)"),
        "unexpected summary: {}",
        link_finding.summary
    );

    let svc_finding = report
        .findings
        .iter()
        .find(|f| f.code == "SERVICE_NOT_CRASHED")
        .expect("expected SERVICE_NOT_CRASHED finding");
    assert!(
        svc_finding.summary.contains("ERROR_PROCESS_ABORTED"),
        "unexpected summary: {}",
        svc_finding.summary
    );
}

#[cfg(feature = "fleet")]
#[test]
fn machine_card_gear1_lan_cards_and_gear2_fleet_pruning() {
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    ));

    // 1. Local `s2 this card`
    match engine.execute_str("this card").unwrap() {
        S2Response::Card(card) => {
            assert_eq!(card.id, "node-zero");
            assert_eq!(card.os, "windows");
            assert_eq!(card.init, "scm");
            assert_eq!(card.mode, CardMode::Local);
            assert_eq!(card.dram_mb, 65_536);
            assert_eq!(card.vram_mb, 24_576);
            assert_eq!(card.storage_buses, ["nvme"]);
            assert_eq!(card.health, s2_spec::CardHealth::Attention);
            assert!(card.anomalies >= 4);
        }
        other => panic!("expected Card, got {other:?}"),
    }

    // 2. Gear-1 zero-TCP `s2 peer.inventory where dram_mb lt 8192 count`
    match engine
        .execute_str("peer.inventory where dram_mb lt 8192 count")
        .unwrap()
    {
        S2Response::ScalarCount { domain, count } => {
            assert_eq!(domain, "system.peer.inventory");
            assert_eq!(count, 1);
        }
        other => panic!("expected ScalarCount, got {other:?}"),
    }

    // 2b. `s2 system.peer.inventory where health=attention` matches `test-01`
    match engine
        .execute_str("system.peer.inventory where health=attention select id,distro,vram_mb")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.peer.inventory");
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "test-01");
            assert_eq!(rows[0]["vram_mb"], 8192);
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 3. Gear-2 capability pruning: `s2 fleet/all system.compute.memory.inventory where medium=vram`
    // Must query `workstation-01` & `test-01` and skip `node-small` (vram_mb == 0)
    match engine
        .execute_str("fleet/all system.compute.memory.inventory where medium=vram")
        .unwrap()
    {
        S2Response::FleetResult {
            target,
            queried_hosts,
            skipped_hosts,
            failures,
            results,
            ..
        } => {
            assert_eq!(target, "all");
            assert_eq!(queried_hosts, vec!["workstation-01", "test-01"]);
            assert_eq!(skipped_hosts, vec!["node-small"]);
            assert!(failures.is_empty());
            assert_eq!(results.len(), 2);
            assert_eq!(results[0].host, "workstation-01");
            assert_eq!(results[1].host, "test-01");
            match &results[0].response {
                S2Response::QueryResult { count, rows, .. } => {
                    assert_eq!(*count, 1);
                    assert_eq!(rows[0]["total_mb"], 24_576);
                }
                other => panic!("expected QueryResult from peer, got {other:?}"),
            }
        }
        other => panic!("expected FleetResult, got {other:?}"),
    }

    // 4. Gear-2 `s2 fleet/all doctor` hits all 3 peers
    match engine.execute_str("fleet/all doctor").unwrap() {
        S2Response::FleetResult {
            queried_hosts,
            skipped_hosts,
            failures,
            results,
            ..
        } => {
            assert_eq!(queried_hosts.len(), 3);
            assert!(skipped_hosts.is_empty());
            assert!(failures.is_empty());
            assert_eq!(results.len(), 3);
            let test01 = results.iter().find(|r| r.host == "test-01").unwrap();
            assert!(matches!(
                &test01.response,
                S2Response::Doctor(d)
                    if d.health == s2_spec::CardHealth::Attention && d.anomaly_count == 1
            ));
        }
        other => panic!("expected FleetResult, got {other:?}"),
    }

    // 5. Gear-2 targeted peer `s2 fleet/test-01 storage.volume.inventory` + unknown peer NotFound
    match engine
        .execute_str("fleet/test-01 storage.volume.inventory")
        .unwrap()
    {
        S2Response::FleetResult {
            target,
            queried_hosts,
            results,
            ..
        } => {
            assert_eq!(target, "test-01");
            assert_eq!(queried_hosts, vec!["test-01"]);
            assert_eq!(results.len(), 1);
            assert!(matches!(
                &results[0].response,
                S2Response::QueryResult { domain, count: 1, .. } if domain == "system.storage.volume.inventory"
            ));
        }
        other => panic!("expected FleetResult, got {other:?}"),
    }

    let err = engine.execute_str("fleet/ghost-box doctor").unwrap_err();
    assert!(matches!(err, S2Error::NotFound { domain, .. } if domain == "system.peer.inventory"));
}

#[tokio::test]
async fn watch_lan_cards_streams_discovered_peers() {
    let engine = Arc::new(S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    ));
    let cmd =
        parse_command_str("watch peer.inventory where health=attention take 1 within 2s").unwrap();
    let S2Command::Watch(spec) = cmd else {
        panic!("expected Watch");
    };
    assert_eq!(spec.domain, ResourcePath::PEER_INVENTORY);
    assert!(spec.point_key.is_none());

    let events: Vec<_> = engine
        .watch(spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].key, "test-01");
    assert_eq!(events[0].row["distro"], "CachyOS");
}

#[test]
fn host_snapshot_and_diff_end_to_end() {
    let engine = fixture_engine();
    let tmp_path = crate::test_support::unique_path("test-snapshot.json");
    let path_str = tmp_path.to_string_lossy().into_owned();

    // Capture & write snapshot
    let snap = match engine
        .execute_str(&format!("this snapshot \"{path_str}\""))
        .unwrap()
    {
        S2Response::Snapshot { snapshot, saved_to } => {
            assert_eq!(saved_to.as_deref(), Some(path_str.as_str()));
            assert_eq!(snapshot.hostname, "node-zero");
            assert_eq!(snapshot.dram_used_mb, 24_576);
            assert_eq!(snapshot.vram_used_mb, 4_096);
            snapshot
        }
        other => panic!("expected Snapshot, got {other:?}"),
    };

    // Diff against identical baseline is clean
    match engine
        .execute_str(&format!("this diff \"{path_str}\""))
        .unwrap()
    {
        S2Response::Diff(diff) => {
            assert!(diff.clean);
            assert_eq!(diff.dram_delta_mb, 0);
            assert_eq!(diff.vram_delta_mb, 0);
            assert!(diff.sockets_added.is_empty());
            assert!(diff.services_changed.is_empty());
        }
        other => panic!("expected Diff, got {other:?}"),
    }

    let mut legacy = serde_json::to_value(&snap).unwrap();
    legacy.as_object_mut().unwrap().remove("coverage");
    fs::write(&tmp_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let legacy_error = engine
        .execute_str(&format!("this diff \"{path_str}\""))
        .unwrap_err();
    assert!(legacy_error.to_string().contains("Capture a new baseline"));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&tmp_path).unwrap()).unwrap(),
        legacy
    );

    // Mutate baseline file slightly to verify drift reporting
    let mut modified = snap;
    modified.dram_used_mb -= 512;
    modified.services.insert("Spooler".into(), "up".into());
    modified
        .sockets
        .push("tcp 0.0.0.0:9999 (old-daemon)".into());
    fs::write(&tmp_path, serde_json::to_string_pretty(&modified).unwrap()).unwrap();

    match engine
        .execute_str(&format!("this diff \"{path_str}\""))
        .unwrap()
    {
        S2Response::Diff(diff) => {
            assert!(!diff.clean);
            assert_eq!(diff.dram_delta_mb, 512);
            assert_eq!(diff.sockets_removed, vec!["tcp 0.0.0.0:9999 (old-daemon)"]);
            assert_eq!(diff.services_changed.len(), 1);
            assert_eq!(diff.services_changed[0].id, "Spooler");
            assert_eq!(diff.services_changed[0].before, "up");
            assert_eq!(diff.services_changed[0].after, "down");
        }
        other => panic!("expected Diff, got {other:?}"),
    }

    let _ = fs::remove_file(&tmp_path);
}

#[test]
fn evaluate_doctor_maps_should_vs_must_severities_accurately() {
    use s2_spec::{
        AnomalySeverity, MemoryMedium, RawMemoryPoolAtom, RawSocketAtom, RawStorageVolumeAtom,
        SocketProto, SocketState,
    };

    // 92% memory (#[should]) -> advisory; 96% memory -> critical
    let mems = vec![
        MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "dram-warn".into(),
            name: "DRAM 92%".into(),
            medium: MemoryMedium::dram,
            adapter: "system".into(),
            total_mb: 1000,
            used_mb: 920,
            available_mb: 80,
        }),
        MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "dram-crit".into(),
            name: "DRAM 96%".into(),
            medium: MemoryMedium::dram,
            adapter: "system".into(),
            total_mb: 1000,
            used_mb: 960,
            available_mb: 40,
        }),
    ];
    // 93% storage (#[should]) -> advisory; 97% storage -> critical
    let vols = vec![
        StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "d".into(),
            mount: "D:\\".into(),
            label: "Data".into(),
            filesystem: "NTFS".into(),
            bus: BusFamily::nvme,
            removable: false,
            readonly: false,
            total_mb: 1000,
            available_mb: 70,
        }),
        StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "e".into(),
            mount: "E:\\".into(),
            label: "Full".into(),
            filesystem: "NTFS".into(),
            bus: BusFamily::sata,
            removable: false,
            readonly: false,
            total_mb: 1000,
            available_mb: 30,
        }),
    ];
    // Unprivileged exposed socket (pid: None) -> warning + "pid unprivileged"
    let socks = vec![SocketBinding::from_atom(RawSocketAtom {
        protocol: SocketProto::tcp,
        local_addr: "0.0.0.0".into(),
        port: 6379,
        state: SocketState::listen,
        pid: None,
        process_name: "unprivileged".into(),
    })];

    let report = evaluate_doctor("sev-host", &mems, &vols, &[], &socks, &[]);
    assert_eq!(report.anomaly_count, 5);

    let f = |id: &str| {
        report
            .findings
            .iter()
            .find(|x| x.entity_id == id)
            .unwrap_or_else(|| panic!("missing finding for {id}"))
    };
    assert_eq!(f("dram-warn").severity, AnomalySeverity::advisory);
    assert_eq!(f("dram-crit").severity, AnomalySeverity::critical);
    assert_eq!(f("d").severity, AnomalySeverity::advisory);
    assert_eq!(f("e").severity, AnomalySeverity::critical);
    let sock_f = f("tcp-0.0.0.0:6379-unpriv");
    assert_eq!(sock_f.severity, AnomalySeverity::warning);
    assert!(sock_f.summary.contains("pid unprivileged"));
}

#[test]
fn ask_resolves_card_lan_fleet_snapshot_and_diff_intents() {
    let engine = fixture_engine();

    let lan_ram = engine.ask("how many machines have less than 8gb ram");
    assert_eq!(lan_ram.matches[0].domain, "system.peer.inventory");
    assert!(lan_ram.matches[0].cli.contains("peer.inventory"));

    let card_q = engine.ask("machine card identity");
    assert_eq!(card_q.matches[0].cli, "s2 card");

    let fleet_doc = engine.ask("run doctor audit across all lan fleet peers");
    assert_eq!(fleet_doc.matches[0].cli, "s2 fleet/all doctor");

    let snap_q = engine.ask("save host baseline snapshot");
    assert_eq!(snap_q.matches[0].cli, "s2 snapshot baseline.json");

    let diff_q = engine.ask("compare drift diff against baseline");
    assert_eq!(diff_q.matches[0].cli, "s2 diff baseline.json");
}

#[test]
fn implicit_and_explicit_this_parse_and_execute_identically() {
    let engine = fixture_engine();

    // Parser equivalence: clean `this`-free form vs backwards-compatible explicit `this <cmd>`
    let pairs = [
        ("card", "this card"),
        ("doctor", "this doctor"),
        (
            "system.compute.memory.inventory",
            "this system.compute.memory.inventory",
        ),
        ("snapshot baseline.json", "this snapshot baseline.json"),
        ("diff baseline.json", "this diff baseline.json"),
        (
            "system.device.inventory where bus.bottlenecked",
            "this system.device.inventory where bus.bottlenecked",
        ),
        (
            "system.service.inventory having dependencies where target=RpcSs",
            "this system.service.inventory having dependencies where target=RpcSs",
        ),
        ("service/RpcSs plan stop", "this service/RpcSs plan stop"),
        (
            "watch system.service.inventory where status=up take 2 within 3s",
            "this watch system.service.inventory where status=up take 2 within 3s",
        ),
        (
            "system.compute.memory.inventory also system.storage.volume.inventory",
            "this system.compute.memory.inventory also system.storage.volume.inventory",
        ),
    ];

    for (clean, explicit) in pairs {
        let parsed_clean =
            parse_command_str(clean).unwrap_or_else(|e| panic!("failed to parse `{clean}`: {e}"));
        let parsed_explicit = parse_command_str(explicit)
            .unwrap_or_else(|e| panic!("failed to parse `{explicit}`: {e}"));
        assert_eq!(
            parsed_clean, parsed_explicit,
            "AST mismatch between `{clean}` and `{explicit}`"
        );
    }

    // Execution equivalence across representative commands
    for (clean, explicit) in [
        ("card", "this card"),
        ("doctor", "this doctor"),
        (
            "system.service.inventory having dependencies where target=RpcSs orderby id asc",
            "this system.service.inventory having dependencies where target=RpcSs orderby id asc",
        ),
        (
            "system.device.inventory where bus.bottlenecked orderby id asc",
            "this system.device.inventory where bus.bottlenecked orderby id asc",
        ),
        ("service/RpcSs plan stop", "this service/RpcSs plan stop"),
    ] {
        let mut resp_clean = engine.execute_str(clean).unwrap();
        let mut resp_explicit = engine.execute_str(explicit).unwrap();
        for resp in [&mut resp_clean, &mut resp_explicit] {
            if let S2Response::Doctor(doc) = resp {
                doc.coverage.observed_at_ms = 0;
                for s in &mut doc.coverage.sources {
                    s.observed_at_ms = 0;
                }
            }
        }
        assert_eq!(
            resp_clean, resp_explicit,
            "response mismatch between `{clean}` and `{explicit}`"
        );
    }

    // Bare `this` still executes host rollup
    assert!(matches!(
        engine.execute_str("this").unwrap(),
        S2Response::HostRollup(_)
    ));
}

#[cfg(feature = "fleet")]
#[test]
fn verified_self_read_survives_missing_multicast_but_never_overrides_a_denial() {
    struct NoEcho(bool);
    impl FleetProvider for NoEcho {
        fn local_fleet_id(&self) -> Option<String> {
            Some("garden".into())
        }
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            Ok(vec![])
        }
        fn discover_for_query(
            &self,
            _: &str,
        ) -> Result<(Vec<MachineCard>, Vec<FleetHostFailure>), S2Error> {
            let denied = FleetHostFailure {
                host: "GARDEN".into(),
                kind: FleetFailureKind::PolicyDenied,
                error: "not available".into(),
            };
            Ok((vec![], if self.0 { vec![denied] } else { vec![] }))
        }
        fn remote_exec(&self, _: &MachineCard, _: &str) -> Result<S2Response, S2Error> {
            panic!("unexpected tunnel")
        }
    }
    for denied in [false, true] {
        let engine =
            S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(NoEcho(denied)));
        for cmd in [
            "fleet/all",
            "fleet/Garden card",
            "fleet/* service.inventory count",
        ] {
            let S2Response::FleetResult {
                results, failures, ..
            } = engine.execute_str(cmd).unwrap()
            else {
                panic!("expected fleet")
            };
            assert_eq!(
                (results.len(), failures.len()),
                if denied { (0, 1) } else { (1, 0) }
            );
        }
        assert!(engine.execute_str("fleet/other card").is_err());
    }
}

#[cfg(feature = "fleet")]
#[test]
fn roster_self_query_never_opens_a_member_tunnel() {
    struct SelfProvider;
    impl FleetProvider for SelfProvider {
        fn local_fleet_id(&self) -> Option<String> {
            Some("garden".into())
        }
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            let mut card = FixtureFleetProvider::sample_cards().remove(0);
            card.id = "GARDEN".into();
            card.trust = s2_spec::CardTrust::Verified;
            Ok(vec![card])
        }
        fn supports_wire_query(&self) -> bool {
            true
        }
        fn remote_exec(&self, _: &MachineCard, _: &str) -> Result<S2Response, S2Error> {
            panic!("unexpected self execution")
        }
    }
    let engine = S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(SelfProvider));
    for cmd in [
        "fleet/all system.metric.inventory select id,current_value",
        "fleet/garden card",
        "fleet/garden ask gpu",
        "fleet/garden describe audio.playback.volume",
        "fleet/garden snapshot",
        "fleet/all service.inventory where id=Spooler plan restart",
    ] {
        let S2Response::FleetResult {
            results, failures, ..
        } = engine.execute_str(cmd).unwrap()
        else {
            panic!("expected a fleet response");
        };
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(results.len(), 1);
    }
    let scoped = engine.for_caller(TrustRing::Local, true);
    let S2Response::FleetResult {
        results, failures, ..
    } = scoped
        .execute_str("fleet/all update plan install scope=security")
        .unwrap()
    else {
        panic!("expected fleet preview")
    };
    assert!(failures.is_empty());
    assert_eq!(results.len(), 1);
    let S2Response::NamespaceReceipt(receipt) = &results[0].response else {
        panic!("expected local receipt")
    };
    assert!(receipt.dry_run);
    assert_eq!(receipt.current.as_ref().unwrap()["scope"], "security");
    assert!(matches!(
        scoped.execute_str("fleet/all update do install scope=security"),
        Err(S2Error::PolicyDenied(_))
    ));
    let preview = scoped
        .execute_str("fleet/all power.policy plan awake")
        .unwrap();
    assert!(preview.action_failed());
    let S2Response::FleetResult { failures, .. } = preview else {
        panic!("expected fleet result")
    };
    assert_eq!(failures.len(), 1);
    assert_eq!(
        failures[0].kind,
        s2_spec::FleetFailureKind::CapabilityUnavailable
    );
    // A caller-level denial precedes discovery, including a verified self slot.
    assert!(matches!(
        scoped.execute_str("fleet/garden power.policy do restore"),
        Err(S2Error::PolicyDenied(_))
    ));
    let report = engine
        .recommend_workload("all", WorkloadSpec::for_profile(WorkloadProfile::Build))
        .unwrap();
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.candidates[0].host, "GARDEN");
}

struct MockKoiFleetProvider {
    summary: KoiSpaceSummary,
    explain_payload: Option<Value>,
}

impl FleetProvider for MockKoiFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        Ok(FixtureFleetProvider::sample_cards())
    }

    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
        FixtureFleetProvider.remote_exec(peer, cmd)
    }

    fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
        Some(self.summary.clone())
    }

    fn koi_explain(&self, _target: &str) -> Option<Value> {
        self.explain_payload.clone()
    }
}

struct SocketServiceAdapter;

impl HostAdapter for SocketServiceAdapter {
    fn info(&self) -> AdapterInfo {
        FixtureAdapter.info()
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        FixtureAdapter.host_facts()
    }
}

impl ComputeAdapter for SocketServiceAdapter {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        FixtureAdapter.memory_pools()
    }
}

impl StorageAdapter for SocketServiceAdapter {
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        FixtureAdapter.storage_volumes()
    }
}

impl DeviceAdapter for SocketServiceAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        FixtureAdapter.devices()
    }
}

impl RuntimeAdapter for SocketServiceAdapter {
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        use s2_spec::{
            RawServiceAtom, ServiceExposure, ServiceKind, ServiceRecoveryAction, ServiceStartMode,
        };
        let mut rows = FixtureAdapter.services(None)?;
        rows.push(ServiceRecord::from_atom(RawServiceAtom {
            id: "docker".into(),
            display_name: "Docker Engine".into(),
            description: "Container runtime daemon".into(),
            status: ServiceStatus::up,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::own_process,
            pid: Some(5001),
            can_stop: true,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: 0,
            dependents_running: 0,
            working_set_mb: 120,
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: "dockerd.exe".into(),
            account: "LocalSystem".into(),
            caller_elevated: false,
        }));
        rows.push(ServiceRecord::from_atom(RawServiceAtom {
            id: "my-api".into(),
            display_name: "Custom API Service".into(),
            description: "Internal HTTP API".into(),
            status: ServiceStatus::up,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::own_process,
            pid: Some(4242),
            can_stop: true,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: 0,
            dependents_running: 0,
            working_set_mb: 64,
            listening_ports: 1,
            exposure: ServiceExposure::loopback,
            binary_path: "C:\\apps\\my-api.exe".into(),
            account: "LocalSystem".into(),
            caller_elevated: false,
        }));
        if let Some(k) = point_key {
            rows.retain(|r| r.id.eq_ignore_ascii_case(k));
        }
        Ok(rows)
    }

    fn service_dependencies(&self) -> Result<Vec<s2_spec::ServiceDependency>, S2Error> {
        FixtureAdapter.service_dependencies()
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        FixtureAdapter.processes()
    }

    fn service_operation(
        &self,
        svc: &s2_spec::ServiceRecord,
        verb: s2_spec::ServiceVerb,
    ) -> Result<crate::adapter::ServiceOperation, S2Error> {
        FixtureAdapter.service_operation(svc, verb)
    }
}

impl NetworkAdapter for SocketServiceAdapter {
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        FixtureAdapter.sockets()
    }
}

impl PowerAdapter for SocketServiceAdapter {}

impl PackagesAdapter for SocketServiceAdapter {}

impl DesktopAdapter for SocketServiceAdapter {}

impl MetaAdapter for SocketServiceAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        FixtureAdapter.metrics()
    }
}

#[cfg(feature = "media")]
impl crate::adapter::MediaAdapter for SocketServiceAdapter {
    fn media_host(&self) -> String {
        self.info().adapter_id
    }
}

#[test]
fn lan_cards_filter_by_card_trust_and_ask_intents() {
    let engine =
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider));

    match engine
        .execute_str("peer.inventory where trust=verified orderby id asc")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.peer.inventory");
            assert_eq!(count, 2);
            assert_eq!(rows[0]["id"], "test-01");
            assert_eq!(rows[1]["id"], "workstation-01");
            assert_eq!(rows[1]["trust"], "verified");
            assert_eq!(rows[1]["https_url"], "https://s2.workstation-01.internal");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    match engine
        .execute_str("peer.inventory where trust=ambient")
        .unwrap()
    {
        S2Response::QueryResult { count, rows, .. } => {
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "node-small");
            assert_eq!(rows[0]["trust"], "ambient");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // Cold `ask` intents for explain & verified LAN cards
    let explain_ask = engine.ask("why is jellyfin unreachable explain trace");
    assert_eq!(explain_ask.matches[0].cli, "s2 explain <target>");

    let verified_ask = engine.ask("list cryptographically verified certmesh lan machines");
    assert_eq!(
        verified_ask.matches[0].cli,
        "s2 peer.inventory where trust=verified"
    );
}

#[test]
fn explain_standalone_and_parse_errors() {
    let engine = fixture_engine();

    // Missing target yields helpful Usage hint
    let err = parse_command_str("explain").unwrap_err();
    assert!(matches!(
        err,
        S2Error::Parse { ref hint, .. } if hint.contains("Usage: s2 explain <service-or-route>")
    ));
    assert_eq!(
        parse_command_str("explain Spooler").unwrap(),
        parse_command_str("this explain Spooler").unwrap()
    );

    // Standalone Koi summary reports connected=false
    assert!(!engine.koi_space_summary().connected);

    // Local card stays CardTrust::Local without Koi
    match engine.execute_str("card").unwrap() {
        S2Response::Card(card) => {
            assert_eq!(card.trust, s2_spec::CardTrust::Local);
            assert!(card.https_url.is_empty());
        }
        other => panic!("expected Card, got {other:?}"),
    }

    // Vertical-only explain on crashed service `Spooler`
    match engine.execute_str("explain Spooler").unwrap() {
        S2Response::Explain(report) => {
            assert_eq!(report.target, "Spooler");
            assert!(!report.koi_connected);
            assert!(report.verdict.contains("Spooler"));
            assert!(
                report.steps.iter().any(|s| {
                    s.axis == "horizontal" && s.layer == "koi" && s.status == "unknown"
                })
            );
            assert!(report.steps.iter().any(|s| {
                s.axis == "vertical" && s.layer == "s2.services" && s.status == "attention"
            }));
            assert!(
                report
                    .inspect_cmds
                    .iter()
                    .any(|c| c == "s2 service[Spooler]")
            );
            assert!(report.inspect_cmds.iter().any(|c| c == "s2 doctor"));
        }
        other => panic!("expected Explain, got {other:?}"),
    }
}

#[test]
fn explain_and_card_and_mutation_blast_radius_with_koi_connected() {
    let koi_summary = KoiSpaceSummary {
        connected: true,
        koi_url: "http://127.0.0.1:5641".into(),
        koi_version: "0.4.0".into(),
        space_name: "home-lab".into(),
        suffix: "internal".into(),
        machine_name: "node-zero".into(),
        s2_https_url: Some("https://s2.node-zero.internal".into()),
        verified_machines: vec!["node-zero".into(), "workstation-01".into()],
        uninstrumented_machines: Vec::new(),
        local_routes: vec![
            KoiRouteInfo {
                prefix: "substrate".into(),
                fqdn: "substrate.node-zero.internal".into(),
                url: "https://substrate.node-zero.internal".into(),
                upstream: "http://127.0.0.1:7722".into(),
                source: "proxy".into(),
                loopback_only: true,
            },
            KoiRouteInfo {
                prefix: "ghost-app".into(),
                fqdn: "ghost-app.node-zero.internal".into(),
                url: "https://ghost-app.node-zero.internal".into(),
                upstream: "http://127.0.0.1:19999".into(),
                source: "proxy".into(),
                loopback_only: false,
            },
        ],
        local_offers_count: 2,
    };

    let mock_fleet = Arc::new(MockKoiFleetProvider {
        summary: koi_summary,
        explain_payload: Some(serde_json::json!({
            "verdict": "DNS and TLS certificate healthy for route",
            "status": "ok",
            "steps": [
                { "layer": "koi.dns", "status": "ok", "detail": "Resolved via local Koi DNS" },
                { "layer": "koi.tls", "status": "ok", "detail": "Valid Certmesh leaf cert" }
            ]
        })),
    });

    let engine = S2Engine::isolated_with_fleet(Arc::new(SocketServiceAdapter), mock_fleet);

    // 1. Local card enriched to Verified + s2_https_url
    match engine.execute_str("card").unwrap() {
        S2Response::Card(card) => {
            assert_eq!(card.trust, s2_spec::CardTrust::Verified);
            assert_eq!(card.https_url, "https://s2.node-zero.internal");
        }
        other => panic!("expected Card, got {other:?}"),
    }

    // 2. Full-stack explain correlates Koi route `substrate` -> upstream port 7722 -> `s2.exe` socket & `my-api` service (pid 4242)!
    match engine.execute_str("explain substrate").unwrap() {
        S2Response::Explain(report) => {
            assert!(report.koi_connected);
            assert!(
                report
                    .steps
                    .iter()
                    .any(|s| s.axis == "horizontal" && s.layer == "koi.route")
            );
            assert!(
                report
                    .steps
                    .iter()
                    .any(|s| s.axis == "horizontal" && s.layer == "koi.dns")
            );
            assert!(report.steps.iter().any(|s| {
                s.axis == "vertical" && s.layer == "s2.sockets" && s.detail.contains("7722")
            }));
            assert!(report.steps.iter().any(|s| {
                s.axis == "vertical" && s.layer == "s2.processes" && s.detail.contains("s2.exe")
            }));
            assert!(report.steps.iter().any(|s| {
                s.axis == "vertical" && s.layer == "s2.services" && s.detail.contains("my-api")
            }));
            assert!(
                report
                    .inspect_cmds
                    .iter()
                    .any(|c| c == "s2 system.network.socket.inventory where port=7722")
            );
            assert!(
                report
                    .inspect_cmds
                    .iter()
                    .any(|c| c == "s2 service[my-api]")
            );
        }
        other => panic!("expected Explain, got {other:?}"),
    }

    // 3. Explain on unreachable route `ghost-app` (upstream port 19999 not listening) reports missing socket & Unreachable verdict
    match engine.execute_str("explain ghost-app").unwrap() {
        S2Response::Explain(report) => {
            assert!(report.koi_connected);
            assert!(report.verdict.starts_with("Unreachable:"));
            assert!(report.steps.iter().any(|s| {
                s.axis == "vertical"
                    && s.layer == "s2.sockets"
                    && s.status == "missing"
                    && s.detail.contains("19999")
            }));
        }
        other => panic!("expected Explain, got {other:?}"),
    }

    // 4. MutationReceipt.horizontal_routes populated for runtime service (`docker`) -> all local routes
    match engine.execute_str("service/docker plan restart").unwrap() {
        S2Response::Mutation(receipt) => {
            assert_eq!(receipt.horizontal_routes.len(), 2);
            assert!(
                receipt
                    .horizontal_routes
                    .iter()
                    .any(|r| r.contains("https://substrate.node-zero.internal"))
            );
            assert!(
                receipt
                    .horizontal_routes
                    .iter()
                    .any(|r| r.contains("https://ghost-app.node-zero.internal"))
            );
        }
        other => panic!("expected Mutation, got {other:?}"),
    }

    // 5. MutationReceipt.horizontal_routes populated via listening socket PID match (`my-api` owns PID 4242 -> port 7722)
    match engine.execute_str("service/my-api plan stop").unwrap() {
        S2Response::Mutation(receipt) => {
            assert_eq!(receipt.horizontal_routes.len(), 1);
            assert!(receipt.horizontal_routes[0].contains("https://substrate.node-zero.internal"));
        }
        other => panic!("expected Mutation, got {other:?}"),
    }

    // 6. Unrelated service (`EventLog`) has empty horizontal_routes
    match engine.execute_str("service/EventLog plan restart").unwrap() {
        S2Response::Mutation(receipt) => {
            assert!(receipt.horizontal_routes.is_empty());
        }
        other => panic!("expected Mutation, got {other:?}"),
    }
}

#[test]
fn capabilities_linqr_filtering_and_machine_card_namespace_caps() {
    let engine = fixture_engine();

    // Full LinqR query over `capabilities` (and `this system.capability.inventory`)
    match engine
        .execute_str("system.capability.inventory where namespace startswith system.audio and access=rw select namespace,value_type")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.capability.inventory");
            assert_eq!(count, 6);
            let namespaces: Vec<&str> = rows
                .iter()
                .filter_map(|r| r.get("namespace").and_then(Value::as_str))
                .collect();
            assert!(namespaces.contains(&"system.audio.playback.volume"));
            assert!(namespaces.contains(&"system.audio.playback.muted"));
            assert!(namespaces.contains(&"system.audio.playback.default"));
            assert!(namespaces.contains(&"system.audio.recording.default"));
        }
        other => panic!("expected QueryResult for capabilities, got {other:?}"),
    }

    match engine
        .execute_str("this system.capability.inventory where sensitivity=secret count")
        .unwrap()
    {
        S2Response::ScalarCount { domain, count } => {
            assert_eq!(domain, "system.capability.inventory");
            assert_eq!(
                count as usize,
                engine
                    .reconciled_capabilities(TrustRing::Local, false)
                    .iter()
                    .filter(|d| d.sensitivity == NamespaceSensitivity::Secret)
                    .count()
            );
        }
        other => panic!("expected ScalarCount, got {other:?}"),
    }

    // MachineCard.caps appends deduplicated top-level system.* namespaces within mDNS budget
    match engine.execute_str("card").unwrap() {
        S2Response::Card(card) => {
            assert!(card.caps.iter().any(|tag| tag == "system.audio"));
            assert!(card.caps.iter().any(|tag| tag == "system.appearance"));
            assert!(card.caps.iter().any(|tag| tag == "system.clock"));
            assert!(card.caps.iter().any(|tag| tag == "system.clipboard"));
            assert!(card.caps.iter().any(|tag| tag == "system.console"));
            assert!(card.caps.iter().any(|tag| tag == "system.display"));
            let txt = card.to_mdns_txt();
            let encoded_bytes: usize = txt.iter().map(|(k, v)| 1 + k.len() + 1 + v.len()).sum();
            assert!(
                encoded_bytes <= 400,
                "MachineCard mDNS TXT exceeded budget: {encoded_bytes} bytes"
            );
        }
        other => panic!("expected Card, got {other:?}"),
    }
}

#[test]
fn tier0_namespaces_get_set_run_describe_and_collections() {
    let engine = fixture_engine();

    // 1. Subtree + scalar reads (bare moniker, `get`, `this get`)
    match engine.execute_str("audio").unwrap() {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.audio");
            assert_eq!(rep.kind, s2_spec::NamespaceKind::Subtree);
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }
    match engine
        .execute_str("this get audio.playback.volume")
        .unwrap()
    {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.audio.playback.volume");
            assert_eq!(rep.value, s2_spec::NamespaceValue::Float { value: 0.72 });
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    // 2. Collection LinqR queries including singular `system.audio.device`
    match engine
        .execute_str("system.audio.inventory select id,name")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.audio.inventory");
            assert_eq!(count, 5);
            assert!(
                rows.iter()
                    .all(|r| r.get("id").is_some() && r.get("name").is_some())
            );
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }
    match engine
        .execute_str("get audio.playback.inventory where connected select id,volume")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.audio.playback.inventory");
            assert_eq!(count, 3);
            assert!(
                rows.iter()
                    .any(|r| r.get("id") == Some(&json!("stereo-mix")))
            );
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 3. Slash-keyed & bracket-sugar collection item reads and mutations
    match engine
        .execute_str("get playback/stereo-mix.volume")
        .unwrap()
    {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.audio.playback/stereo-mix.volume");
            assert_eq!(rep.value, s2_spec::NamespaceValue::Float { value: 0.65 });
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }
    match engine
        .execute_str("plan set playback[stereo-mix].volume 0.45")
        .unwrap()
    {
        S2Response::NamespaceReceipt(rec) => {
            assert_eq!(rec.namespace, "system.audio.playback/stereo-mix.volume");
            assert_eq!(rec.verb, "set");
            assert!(rec.dry_run);
            assert_eq!(rec.outcome, "planned_dry_run");
            assert_eq!(rec.current, Some(json!(0.45)));
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }

    // 4. Live Ref validation on `system.audio.playback.default`
    let bad_ref = engine
        .execute_str("set audio.playback.default ghost-speaker")
        .unwrap_err();
    match bad_ref {
        S2Error::Query { domain, hint, .. } => {
            assert_eq!(domain, "system.audio.playback.default");
            assert!(hint.contains("speakers-realtek"));
            assert!(hint.contains("stereo-mix"));
        }
        other => panic!("expected Query Ref validation error, got {other:?}"),
    }
    match engine
        .execute_str("this plan set audio.playback.default stereo-mix")
        .unwrap()
    {
        S2Response::NamespaceReceipt(rec) => {
            assert_eq!(rec.namespace, "system.audio.playback.default");
            assert_eq!(rec.current, Some(json!("stereo-mix")));
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }

    // 5. Appearance wallpaper + fit & shell-safe color normalization
    match engine
        .execute_str("set appearance.background.image foo.jpg cover")
        .unwrap()
    {
        S2Response::NamespaceReceipt(rec) => {
            assert_eq!(rec.namespace, "system.appearance.background.image");
            assert_eq!(rec.outcome, "applied");
            assert_eq!(
                rec.current,
                Some(json!({"value": "foo.jpg", "fit": "cover"}))
            );
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }
    match engine
        .execute_str("set appearance.foreground.color ffffff")
        .unwrap()
    {
        S2Response::NamespaceReceipt(rec) => {
            assert_eq!(rec.namespace, "system.appearance.foreground.color");
            assert_eq!(rec.current, Some(json!("#ffffff")));
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }

    // 6. Clock action with dry-run & elevation_required
    match engine
        .execute_str("clock plan sync ntp.service.org")
        .unwrap()
    {
        S2Response::NamespaceReceipt(rec) => {
            assert_eq!(rec.namespace, "system.clock.sync");
            assert_eq!(rec.verb, "run");
            assert!(rec.dry_run);
            assert!(rec.elevation_required);
            assert_eq!(rec.outcome, "planned_dry_run");
            assert_eq!(
                rec.current,
                Some(json!({"ntp.synced": true, "ntp.server": "ntp.service.org"}))
            );
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }

    // 7. Clipboard MIME collection, MIME-hinted read, blob write, and clear action
    match engine
        .execute_str("clipboard.formats where kind=image select mime,bytes")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.clipboard.formats");
            assert_eq!(count, 1);
            assert_eq!(rows[0].get("mime"), Some(&json!("image/png")));
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }
    match engine
        .execute_str("get clipboard.content image/png")
        .unwrap()
    {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.clipboard.content");
            assert_eq!(rep.sensitivity, s2_spec::NamespaceSensitivity::Secret);
            match rep.value {
                s2_spec::NamespaceValue::Blob {
                    mime,
                    bytes,
                    raw_bytes,
                    ..
                } => {
                    assert_eq!(mime, "image/png");
                    assert_eq!(bytes, 4096);
                    assert!(!raw_bytes.is_empty());
                }
                other => panic!("expected Blob, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }
    let clip_path = NamespacePath::parse("clipboard.content").unwrap();
    match engine
        .execute_namespace_set_blob(&clip_path, &[], "image/png", &[1, 2, 3, 4], true)
        .unwrap()
    {
        S2Response::NamespaceReceipt(rec) => {
            assert_eq!(rec.namespace, "system.clipboard.content");
            assert!(rec.dry_run);
            assert_eq!(rec.current.unwrap().get("mime"), Some(&json!("image/png")));
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }
    match engine.execute_str("clipboard do clear").unwrap() {
        S2Response::NamespaceReceipt(rec) => {
            assert_eq!(rec.namespace, "system.clipboard.clear");
            assert_eq!(rec.outcome, "applied");
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }

    // 8. Cold `describe <ns>` for monikers and full paths
    match engine.execute_str("describe audio").unwrap() {
        S2Response::DescribeDomain(desc) => {
            assert_eq!(desc.domain, "system.audio");
            assert!(desc.fields.iter().any(|f| f.name == "count"));
        }
        other => panic!("expected DescribeNamespace, got {other:?}"),
    }
    match engine
        .execute_str("describe system.appearance.background.image")
        .unwrap()
    {
        S2Response::DescribeNamespace(desc) => {
            assert_eq!(desc.namespace, "system.appearance.background.image");
            assert_eq!(desc.params.len(), 2);
            assert_eq!(desc.params[1].name, "fit");
            assert_eq!(desc.params[1].default.as_deref(), Some("cover"));
        }
        other => panic!("expected DescribeNamespace, got {other:?}"),
    }
}

#[cfg(feature = "fleet")]
#[test]
fn capability_unavailable_enriches_siblings_and_fleet_routes_namespaces() {
    let engine =
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider));

    for target in ["audio.equalizer", "power.unregistered", "notify.toast"] {
        assert!(
            matches!(engine.execute_str(&format!("get {target}")),Err(S2Error::Parse{message,hint}) if message.contains(target)&&hint.contains("describe"))
        );
    }
    // Fleet routing for `fleet/all get clock` and `fleet/test-01 plan set audio.playback.volume 0.5`
    match engine.execute_str("fleet/all get clock").unwrap() {
        S2Response::FleetResult {
            queried_hosts,
            failures,
            results,
            ..
        } => {
            assert_eq!(queried_hosts.len(), 3);
            assert!(failures.is_empty());
            assert_eq!(results.len(), 3);
            assert!(matches!(results[0].response, S2Response::NamespaceRead(_)));
        }
        other => panic!("expected FleetResult, got {other:?}"),
    }
    match engine
        .execute_str("fleet/test-01 plan set audio.playback.volume 0.5")
        .unwrap()
    {
        S2Response::FleetResult {
            queried_hosts,
            failures,
            results,
            ..
        } => {
            assert_eq!(queried_hosts, vec!["test-01"]);
            assert!(failures.is_empty());
            assert!(matches!(
                results[0].response,
                S2Response::NamespaceReceipt(_)
            ));
        }
        other => panic!("expected FleetResult, got {other:?}"),
    }

    // Cold `ask` intents cover audio, appearance, clock, clipboard, capabilities, spectrum, policy
    let ask_audio = engine.ask("change microphone playback volume");
    assert!(ask_audio.matches.iter().any(|m| m.cli.contains("audio")));
    let ask_clip = engine.ask("clipboard mime formats");
    assert!(ask_clip.matches.iter().any(|m| m.cli.contains("clipboard")));
    let ask_spec = engine.ask("audio spectrum visualizer frequency bands");
    assert!(
        ask_spec
            .matches
            .iter()
            .any(|m| m.cli.contains("audio.playback.spectrum"))
    );
    let ask_policy = engine.ask("trust ring capability policy exposure");
    assert!(
        ask_policy
            .matches
            .iter()
            .any(|m| m.cli.contains("exposure"))
    );
}

#[cfg(feature = "media")]
#[test]
fn pure_rust_fft_separates_100hz_bass_from_8khz_treble() {
    let sr = 48_000_u32;
    let mut bass_samples = Vec::with_capacity(FFT_SIZE);
    let mut treble_samples = Vec::with_capacity(FFT_SIZE);
    for i in 0..FFT_SIZE {
        let t = (i as f64) / f64::from(sr);
        bass_samples.push((0.85 * (2.0 * std::f64::consts::PI * 100.0 * t).sin()) as f32);
        treble_samples.push((0.85 * (2.0 * std::f64::consts::PI * 8_000.0 * t).sin()) as f32);
    }

    let bass_mags = fft_512_magnitudes(&bass_samples);
    let (b_bass, _b_mid, b_treble, b_centroid) = compute_spectral_summary(&bass_mags, sr);
    assert!(b_bass > 0.80, "expected strong 100Hz bass, got {b_bass}");
    assert!(
        b_treble < 0.05,
        "expected near-zero treble for 100Hz sine, got {b_treble}"
    );
    assert!(
        (60..=220).contains(&b_centroid),
        "expected centroid near 100Hz, got {b_centroid}"
    );
    let bass_bands3 = quantize_magnitudes(&bass_mags, sr, 3);
    assert_eq!(bass_bands3.len(), 3);
    assert!(bass_bands3[0] > 0.80 && bass_bands3[2] < 0.05);

    let treble_mags = fft_512_magnitudes(&treble_samples);
    let (t_bass, t_mid, t_treble, t_centroid) = compute_spectral_summary(&treble_mags, sr);
    assert!(
        t_treble > 0.80,
        "expected strong 8kHz treble, got {t_treble}"
    );
    assert!(
        t_bass < 0.05,
        "expected near-zero bass for 8kHz sine, got {t_bass}"
    );
    assert!(
        t_mid < 0.05,
        "expected near-zero mid for 8kHz sine, got {t_mid}"
    );
    assert!(
        (7_200..=8_800).contains(&t_centroid),
        "expected centroid near 8000Hz, got {t_centroid}"
    );
    let treble_bands3 = quantize_magnitudes(&treble_mags, sr, 3);
    assert!(treble_bands3[2] > 0.80 && treble_bands3[0] < 0.05);
}

#[cfg(feature = "media")]
#[test]
fn beat_detector_triggers_on_onset_and_respects_refractory_cooldown() {
    let mut detector = BeatDetector::new();
    // Quiet ambient floor
    assert!(!detector.update_at(0.03, 0.02, 1000));
    assert!(!detector.update_at(0.04, 0.02, 1033));
    assert!(!detector.update_at(0.03, 0.02, 1066));

    // Sharp bass kick onset -> triggers beat
    assert!(detector.update_at(0.78, 0.42, 1100));

    // Immediate follow-up frames inside ~180ms cooldown must NOT re-trigger
    assert!(!detector.update_at(0.85, 0.45, 1116));
    assert!(!detector.update_at(0.82, 0.44, 1200));

    // Drop back to ambient floor, then another onset after cooldown (>180ms) triggers cleanly
    assert!(!detector.update_at(0.05, 0.03, 1250));
    assert!(!detector.update_at(0.04, 0.03, 1290));
    assert!(detector.update_at(0.80, 0.40, 1340));
}

#[cfg(feature = "media")]
#[test]
fn spectrum_processor_handles_layouts_downmix_and_all_bin_counts() {
    use s2_spec::{AudioChannelLayout, SpectrumOptions};

    let sr = 48_000_u32;
    // 6-channel (5.1) interleaved chunk: strong 120Hz on FL/LFE, strong 6kHz on FR
    let mut samples_51 = Vec::with_capacity(FFT_SIZE * 6);
    for i in 0..FFT_SIZE {
        let t = (i as f64) / f64::from(sr);
        let fl = (0.8 * (2.0 * std::f64::consts::PI * 120.0 * t).sin()) as f32;
        let fr = (0.8 * (2.0 * std::f64::consts::PI * 6_000.0 * t).sin()) as f32;
        let fc = 0.0_f32;
        let lfe = (0.6 * (2.0 * std::f64::consts::PI * 80.0 * t).sin()) as f32;
        let rl = fl * 0.3;
        let rr = fr * 0.3;
        samples_51.extend_from_slice(&[fl, fr, fc, lfe, rl, rr]);
    }
    let chunk = RawAudioChunk {
        device_id: "hdmi-display".into(),
        sample_rate_hz: sr,
        native_channels: 6,
        samples: samples_51,
    };

    for bins in [3u8, 8, 16, 24, 32] {
        // Mono downmix
        let mut mono_proc = SpectrumProcessor::new(SpectrumOptions {
            layout: AudioChannelLayout::Mono,
            bins,
        });
        let mono = mono_proc.push_chunk_at(&chunk, 1000);
        assert_eq!(mono.layout, "mono");
        assert_eq!(mono.bins, bins);
        assert_eq!(mono.bands.len(), usize::from(bins));
        assert_eq!(mono.channels.len(), 1);
        assert!(mono.channels.contains_key("mono"));
        assert!(mono.rms > 0.05);

        // Stereo downmix from 5.1 preserves L bass vs R treble separation
        let mut stereo_proc = SpectrumProcessor::new(SpectrumOptions {
            layout: AudioChannelLayout::Stereo,
            bins,
        });
        let stereo = stereo_proc.push_chunk_at(&chunk, 1000);
        assert_eq!(stereo.layout, "stereo");
        assert_eq!(stereo.channels.len(), 2);
        let left = stereo.channels.get("left").expect("left channel");
        let right = stereo.channels.get("right").expect("right channel");
        assert_eq!(left.len(), usize::from(bins));
        assert_eq!(right.len(), usize::from(bins));
        let n_bins = usize::from(bins);
        let third = (n_bins / 3).max(1);
        let left_low = left[..third].iter().copied().fold(0.0_f64, f64::max);
        let right_low = right[..third].iter().copied().fold(0.0_f64, f64::max);
        let left_high = left[n_bins - third..]
            .iter()
            .copied()
            .fold(0.0_f64, f64::max);
        let right_high = right[n_bins - third..]
            .iter()
            .copied()
            .fold(0.0_f64, f64::max);
        assert!(
            left_low > right_low + 0.5,
            "expected stronger low bands on left ({left_low}) vs right ({right_low}) for bins={bins}"
        );
        assert!(
            right_high > left_high + 0.5,
            "expected stronger high bands on right ({right_high}) vs left ({left_high}) for bins={bins}"
        );
    }

    // Native 5.1 layout preserves all 6 named surround channels
    let mut s51_proc = SpectrumProcessor::new(SpectrumOptions {
        layout: AudioChannelLayout::Native,
        bins: 16,
    });
    let f51 = s51_proc.push_chunk_at(&chunk, 1000);
    assert_eq!(f51.layout, "5.1");
    assert_eq!(f51.channels.len(), 6);
    for ch in ["fl", "fr", "fc", "lfe", "rl", "rr"] {
        assert_eq!(f51.channels.get(ch).map(Vec::len), Some(16));
    }
}

#[cfg(feature = "media")]
#[test]
fn audio_tap_hub_shares_single_tap_and_stops_on_last_drop() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct CountingAudioAdapter {
        starts: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
    }

    impl HostAdapter for CountingAudioAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for CountingAudioAdapter {
        fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for CountingAudioAdapter {
        fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for CountingAudioAdapter {
        fn devices(
            &self,
        ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for CountingAudioAdapter {
        fn services(
            &self,
            point_key: Option<&str>,
        ) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }

        fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for CountingAudioAdapter {
        fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for CountingAudioAdapter {}

    impl PackagesAdapter for CountingAudioAdapter {}

    impl DesktopAdapter for CountingAudioAdapter {}

    impl MetaAdapter for CountingAudioAdapter {
        fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for CountingAudioAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
        fn start_audio_capture(
            &self,
            _device_key: Option<&str>,
            _direction: AudioDirection,
            tx: tokio::sync::broadcast::Sender<Arc<RawAudioChunk>>,
            stop: Arc<AtomicBool>,
        ) -> Result<(AudioCaptureInfo, std::thread::JoinHandle<()>), S2Error> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            let stops = Arc::clone(&self.stops);
            let info = AudioCaptureInfo {
                device_id: "counting-spk".into(),
                sample_rate_hz: 48_000,
                native_channels: 2,
            };
            let handle = std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let _ = tx.send(Arc::new(RawAudioChunk {
                        device_id: "counting-spk".into(),
                        sample_rate_hz: 48_000,
                        native_channels: 2,
                        samples: vec![0.1; FFT_SIZE * 2],
                    }));
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                stops.fetch_add(1, Ordering::SeqCst);
            });
            Ok((info, handle))
        }
    }

    let starts = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let adapter: Arc<dyn crate::MediaAdapter> = Arc::new(CountingAudioAdapter {
        starts: Arc::clone(&starts),
        stops: Arc::clone(&stops),
    });
    let hub = AudioTapHub::new();

    assert_eq!(hub.active_tap_count(), 0);

    let sub1 = hub
        .subscribe(&adapter, None, AudioDirection::Playback)
        .unwrap();
    let sub2 = hub
        .subscribe(&adapter, None, AudioDirection::Playback)
        .unwrap();
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "expected ONE shared OS tap"
    );
    assert_eq!(hub.active_tap_count(), 1);
    assert_eq!(sub1.shared_subscriber_count(), 2);

    drop(sub1);
    assert_eq!(
        stops.load(Ordering::SeqCst),
        0,
        "tap must stay alive while sub2 exists"
    );
    assert_eq!(hub.active_tap_count(), 1);

    drop(sub2);
    assert_eq!(hub.active_tap_count(), 0);
    // Capture thread should observe stop flag and exit promptly
    for _ in 0..40 {
        if stops.load(Ordering::SeqCst) == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        stops.load(Ordering::SeqCst),
        1,
        "capture thread must stop automatically after last subscriber drops"
    );
}

#[cfg(feature = "media")]
#[tokio::test]
async fn watch_audio_spectrum_end_to_end_and_policy_exposure() {
    use futures_util::StreamExt;
    use s2_spec::AudioChannelLayout;

    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));

    // Verify `s2 capability.inventory` populates live policy exposure & includes system.audio.playback.spectrum
    match engine.execute_str("system.capability.inventory").unwrap() {
        S2Response::QueryResult { rows, .. } => {
            let spec_row = rows
                .iter()
                .find(|r| r["namespace"] == "system.audio.playback.spectrum")
                .expect("system.audio.playback.spectrum capability row");
            assert_eq!(spec_row["kind"], "stream");
            assert_eq!(spec_row["exposure"], "stream:mesh");

            let clip_row = rows
                .iter()
                .find(|r| r["namespace"] == "system.clipboard")
                .expect("system.clipboard capability row");
            assert_eq!(clip_row["exposure"], "r:local");
            let content = rows
                .iter()
                .find(|r| r["namespace"] == "system.clipboard.content")
                .unwrap();
            assert_eq!(content["exposure"], "r:local w:local");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // Verify S2Engine::check_policy enforcement
    assert!(
        engine
            .check_policy(
                "system.audio.playback.spectrum",
                PolicyVerb::Stream,
                TrustRing::Mesh,
                false
            )
            .is_ok()
    );
    assert!(matches!(
        engine.check_policy(
            "system.audio.playback.spectrum",
            PolicyVerb::Stream,
            TrustRing::Lan,
            false
        ),
        Err(S2Error::PolicyDenied(_))
    ));

    // Parse & run end-to-end watch audio.playback.spectrum with bins=8 layout=stereo where rms gt 0.01 take 3 every 20ms
    let cmd = parse_command_str(
        "watch audio.playback.spectrum bins=8 layout=stereo where rms gt 0.01 take 3 every 20ms",
    )
    .unwrap();
    let spec = match cmd {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch command, got {other:?}"),
    };
    let target = spec.spectrum.as_ref().expect("spectrum watch target");
    assert_eq!(target.options.bins, 8);
    assert_eq!(target.options.layout, AudioChannelLayout::Stereo);
    assert_eq!(spec.take, Some(3));

    let mut stream = engine.watch(spec);
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.unwrap());
    }
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].domain, "system.audio.playback.spectrum");
    assert_eq!(events[0].event, s2_spec::StreamEventKind::snapshot);
    assert_eq!(events[1].event, s2_spec::StreamEventKind::changed);
    for ev in &events {
        assert_eq!(ev.row["bins"], 8);
        assert_eq!(ev.row["layout"], "stereo");
        assert_eq!(ev.row["bands"].as_array().unwrap().len(), 8);
        let ch = ev.row["channels"].as_object().unwrap();
        assert_eq!(ch["left"].as_array().unwrap().len(), 8);
        assert_eq!(ch["right"].as_array().unwrap().len(), 8);
        assert!(ev.row["rms"].as_f64().unwrap() > 0.01);
    }
    drop(stream);
    assert_eq!(engine.audio_tap_hub().active_tap_count(), 0);

    // Verify per-device recording spectrum watch & `select bands,peak,beat` projection
    let rec_cmd = parse_command_str(
        "watch recording/usb-mic-shure.spectrum bins=16 select bands,peak,beat take 2 every 15ms",
    )
    .unwrap();
    let rec_spec = match rec_cmd {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch command, got {other:?}"),
    };
    let rec_target = rec_spec.spectrum.as_ref().unwrap();
    assert_eq!(rec_target.device_key.as_deref(), Some("usb-mic-shure"));
    assert_eq!(rec_target.direction, AudioDirection::Recording);
    assert_eq!(
        rec_target.policy_namespace(),
        "system.audio.recording/usb-mic-shure.spectrum"
    );

    let mut rec_stream = engine.watch(rec_spec);
    let mut rec_events = Vec::new();
    while let Some(item) = rec_stream.next().await {
        rec_events.push(item.unwrap());
    }
    assert_eq!(rec_events.len(), 2);
    let obj = rec_events[0].row.as_object().unwrap();
    assert_eq!(obj.len(), 3);
    assert_eq!(obj["bands"].as_array().unwrap().len(), 16);
    assert!(obj.contains_key("peak"));
    assert!(obj.contains_key("beat"));
}

#[cfg(feature = "media")]
#[tokio::test]
async fn display_monitors_capture_preview_and_watch_stream_end_to_end() {
    use futures_util::StreamExt;
    use s2_spec::DisplayColorMode;

    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));

    // 1. Subtree `display` (and `screen` moniker)
    for cmd in ["get display", "get system.display"] {
        match engine.execute_str(cmd).unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.display");
                match rep.value {
                    NamespaceValue::Subtree { entries } => {
                        assert_eq!(entries["monitor_count"], 2);
                        assert_eq!(entries["primary"], "mon-1");
                        assert_eq!(entries["resolution"], "1920x1080");
                        assert_eq!(entries["preview_width"], 320);
                    }
                    other => panic!("expected Subtree, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead, got {other:?}"),
        }
    }

    // 2. Collection `display.inventory` with LinqR filtering
    match engine
        .execute_str("get display.inventory where primary select id,width,height,refresh_hz")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.display.inventory");
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "mon-1");
            assert_eq!(rows[0]["width"], 1920);
            assert_eq!(rows[0]["height"], 1080);
            assert_eq!(rows[0]["refresh_hz"], 144);
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 3. `get display.preview` returns valid 320x180 RGB PNG blob
    match engine.execute_str("get display.preview").unwrap() {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.display.preview");
            assert_eq!(rep.sensitivity, NamespaceSensitivity::Secret);
            match rep.value {
                NamespaceValue::Blob {
                    mime,
                    bytes,
                    text,
                    preview,
                    raw_bytes,
                } => {
                    assert_eq!(mime, "image/png");
                    assert_eq!(text, None);
                    assert_eq!(bytes, raw_bytes.len() as u64);
                    assert!(preview.starts_with("image/png 320x180 (rgb, "));
                    assert_eq!(
                        &raw_bytes[0..8],
                        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
                    );
                }
                other => panic!("expected Blob, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    // 4a. Clean per-monitor slash addressing: `get display/mon-2.capture width=160 mode=gray`
    match engine
        .execute_str("get display/mon-2.capture width=160 mode=gray")
        .unwrap()
    {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.display/mon-2.capture");
            match rep.value {
                NamespaceValue::Blob {
                    mime,
                    preview,
                    raw_bytes,
                    ..
                } => {
                    assert_eq!(mime, "image/png");
                    assert!(preview.starts_with("image/png 160x90 (gray, "));
                    assert_eq!(
                        &raw_bytes[0..8],
                        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
                    );
                    assert_eq!(raw_bytes[25], 0);
                }
                other => panic!("expected Blob, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    // 4b. Keyed monitor property: `get display/mon-2.capture width=160 mode=gray`
    match engine
        .execute_str("get display/mon-2.capture width=160 mode=gray")
        .unwrap()
    {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.display/mon-2.capture");
            match rep.value {
                NamespaceValue::Blob {
                    mime,
                    preview,
                    raw_bytes,
                    ..
                } => {
                    assert_eq!(mime, "image/png");
                    assert!(preview.starts_with("image/png 160x90 (gray, "));
                    assert_eq!(
                        &raw_bytes[0..8],
                        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
                    );
                    // IHDR color type at offset 8 (sig) + 4 (len) + 4 (type) + 9 = 25 -> 0 (gray)
                    assert_eq!(raw_bytes[25], 0);
                }
                other => panic!("expected Blob, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    // 5. `watch display.capture width=128 mode=gray take 2 every 20ms within 2s`
    let cmd =
        parse_command_str("watch display.capture width=128 mode=gray take 2 every 20ms within 2s")
            .unwrap();
    let spec = match cmd {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch command, got {other:?}"),
    };
    let target = spec.display.as_ref().expect("display watch target");
    assert_eq!(target.options.width, Some(128));
    assert_eq!(target.options.mode, DisplayColorMode::Gray);
    assert_eq!(spec.take, Some(2));

    let mut stream = engine.watch(spec);
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.unwrap());
    }
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].domain, "system.display.capture");
    assert_eq!(events[0].event, s2_spec::StreamEventKind::snapshot);
    assert_eq!(events[1].event, s2_spec::StreamEventKind::changed);
    assert_eq!(events[0].row["width"], 128);
    assert_eq!(events[0].row["height"], 72);
    assert_eq!(events[0].row["mode"], "gray");
    assert_eq!(events[0].row["motion"], 0.0);
    assert!(!events[0].row["data_b64"].as_str().unwrap().is_empty());
    assert!(
        events[1].row["motion"].as_f64().unwrap() > 0.0,
        "consecutive fixture display frames must produce non-zero motion"
    );

    // 6. Select projection omitting data_b64 + where motion filter on `display/mon-2.capture`
    let sel_spec = parse_display_watch_query_str(
        "display/mon-2.capture",
        "width=64 where motion gt 0.0 select luma,dominant_color,motion take 1 every 15ms within 2s",
    )
    .unwrap();
    let mut sel_stream = engine.watch(sel_spec);
    let mut sel_events = Vec::new();
    while let Some(item) = sel_stream.next().await {
        sel_events.push(item.unwrap());
    }
    assert_eq!(sel_events.len(), 1);
    assert_eq!(sel_events[0].key, "mon-2");
    let obj = sel_events[0].row.as_object().unwrap();
    assert_eq!(obj.len(), 3);
    assert!(obj.contains_key("luma"));
    assert!(obj.contains_key("dominant_color"));
    assert!(obj.contains_key("motion"));
    assert!(!obj.contains_key("data_b64"));

    // 7. Cold `ask` resolves display intents
    let ask_shot = engine.ask("take a screenshot of my display");
    assert!(
        ask_shot
            .matches
            .iter()
            .any(|m| m.cli.contains("display.capture"))
    );
    let ask_mon = engine.ask("list connected monitors resolution refresh hz");
    assert!(
        ask_mon
            .matches
            .iter()
            .any(|m| m.cli.contains("display.inventory"))
    );
}

#[cfg(feature = "media")]
#[tokio::test]
async fn hot_codec_as_format_compression_and_zero_base64_display_raw_stream() {
    use futures_util::StreamExt;
    use s2_spec::DisplayCompression;

    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));

    // 1. `as <format>` on DomainQuery
    match parse_command_str("system.process.inventory take 5 as protobuf").unwrap() {
        S2Command::Query(dq) => {
            assert_eq!(dq.domain, ResourcePath::PROCESS_INVENTORY);
            assert_eq!(dq.wire_query.take, Some(5));
            assert_eq!(
                dq.output_format,
                Some(S2OutputFormat::Wire(WireFormat::Protobuf))
            );
        }
        other => panic!("expected Query, got {other:?}"),
    }
    match parse_command_str("system.service.inventory where status=up as ndjson").unwrap() {
        S2Command::Query(dq) => {
            assert_eq!(
                dq.output_format,
                Some(S2OutputFormat::Wire(WireFormat::Ndjson))
            );
        }
        other => panic!("expected Query, got {other:?}"),
    }

    // 2. `compression=` and `as <format>` on NamespaceGet
    match parse_command_str("get display.preview compression=lossy as image/jpeg").unwrap() {
        S2Command::NamespaceGet {
            capture_opts,
            output_format,
            ..
        } => {
            let opts = capture_opts.expect("capture_opts");
            assert_eq!(opts.compression, DisplayCompression::Lossy);
            assert_eq!(output_format, Some(S2OutputFormat::ImageJpeg));
        }
        other => panic!("expected NamespaceGet, got {other:?}"),
    }
    match parse_command_str("get clipboard.content as image/png").unwrap() {
        S2Command::NamespaceGet {
            mime_hint,
            output_format,
            ..
        } => {
            assert_eq!(mime_hint.as_deref(), Some("image/png"));
            assert_eq!(output_format, Some(S2OutputFormat::ImagePng));
        }
        other => panic!("expected NamespaceGet, got {other:?}"),
    }

    // 3. `compression=` and `as <format>` on WatchSpec (display & audio.playback.spectrum)
    match parse_command_str(
        "watch display.capture width=256 compression=auto every .5s as multipart/x-mixed-replace",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => {
            let target = spec.display.expect("display target");
            assert_eq!(target.options.width, Some(256));
            assert_eq!(target.options.compression, DisplayCompression::Auto);
            assert_eq!(spec.interval, Duration::from_millis(500));
            assert_eq!(
                spec.output_format,
                Some(S2OutputFormat::Wire(WireFormat::MultipartMixedReplace))
            );
        }
        other => panic!("expected Watch, got {other:?}"),
    }
    match parse_command_str("watch audio.playback.spectrum bins=32 every 16ms as cbor").unwrap() {
        S2Command::Watch(spec) => {
            let target = spec.spectrum.expect("spectrum target");
            assert_eq!(target.options.bins, 32);
            assert_eq!(spec.interval, Duration::from_millis(16));
            assert_eq!(
                spec.output_format,
                Some(S2OutputFormat::Wire(WireFormat::Cbor))
            );
        }
        other => panic!("expected Watch, got {other:?}"),
    }

    // 4. S2Engine codec descriptor, stats, proto3 schema, and binary wire row encoding
    let desc = engine.codec_descriptor();
    assert!(desc.entities.len() >= 16);
    let stats = engine.codec_stats();
    assert!(stats.entities >= 16);
    assert!(stats.clauses >= 13);

    let proto = engine.proto_schema("system.process.inventory").unwrap();
    assert!(proto.contains("syntax = \"proto3\";"));
    assert!(proto.contains("message ProcessRecord"));

    let S2Response::QueryResult { rows, .. } = engine
        .execute_str("system.process.inventory take 3")
        .unwrap()
    else {
        panic!("expected QueryResult");
    };
    let pb_bytes = engine
        .encode_rows_for("system.process.inventory", &rows, WireFormat::Protobuf)
        .unwrap();
    let cbor_bytes = engine
        .encode_rows_for("system.process.inventory", &rows, WireFormat::Cbor)
        .unwrap();
    let ndjson_bytes = engine
        .encode_rows_for("system.process.inventory", &rows, WireFormat::Ndjson)
        .unwrap();
    assert!(!pb_bytes.is_empty());
    assert!(!cbor_bytes.is_empty());
    assert_eq!(
        ndjson_bytes.iter().filter(|&&b| b == b'\n').count(),
        rows.len()
    );

    // 5. `get display.preview` (auto -> rust/deflate-png) compresses far smaller than `compression=none` (rust/raw-png)
    let auto_bytes = match engine.execute_str("get display.preview").unwrap() {
        S2Response::NamespaceRead(rep) => match rep.value {
            NamespaceValue::Blob { bytes, preview, .. } => {
                assert!(preview.contains("rust/deflate-png"), "preview: {preview}");
                bytes
            }
            other => panic!("expected Blob, got {other:?}"),
        },
        other => panic!("expected NamespaceRead, got {other:?}"),
    };
    let raw_bytes = match engine
        .execute_str("get display.preview compression=none")
        .unwrap()
    {
        S2Response::NamespaceRead(rep) => match rep.value {
            NamespaceValue::Blob { bytes, preview, .. } => {
                assert!(preview.contains("rust/raw-png"), "preview: {preview}");
                bytes
            }
            other => panic!("expected Blob, got {other:?}"),
        },
        other => panic!("expected NamespaceRead, got {other:?}"),
    };
    assert!(
        auto_bytes < raw_bytes,
        "expected deflate PNG ({auto_bytes} B) < raw PNG ({raw_bytes} B)"
    );

    // 6. Zero-Base64 `subscribe_display_raw` with `where motion gt 0.0` + hub auto-shutdown
    let raw_spec = parse_display_watch_query_str(
        "display.capture",
        "width=128 compression=auto where motion gt 0.0 take 1 every 15ms within 2s as multipart/x-mixed-replace",
    )
    .unwrap();
    let mut raw_stream = engine.subscribe_display_raw(raw_spec);
    let mut packets = Vec::new();
    while let Some(item) = raw_stream.next().await {
        packets.push(item.unwrap());
    }
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].frame.encoder, "rust/deflate-png");
    assert!(packets[0].frame.motion > 0.0);
    assert!(
        packets[0].frame.data_b64.is_empty(),
        "subscribe_display_raw must skip Base64 encoding"
    );
    assert!(!packets[0].raw_bytes.is_empty());
    drop(raw_stream);
    assert_eq!(engine.display_capture_hub().active_stream_count(), 0);
}

#[test]
fn parse_watch_command_supports_tier0_namespaces_and_aliases() {
    let cases = [
        (
            "watch audio.inventory",
            "system.audio.inventory",
            "system.audio.inventory",
        ),
        (
            "watch audio.inventory",
            "system.audio.inventory",
            "system.audio.inventory",
        ),
        (
            "watch system.audio.inventory",
            "system.audio.inventory",
            "system.audio.inventory",
        ),
        (
            "watch system.audio.inventory",
            "system.audio.inventory",
            "system.audio.inventory",
        ),
        (
            "watch audio.playback.inventory",
            "system.audio.playback.inventory",
            "system.audio.inventory",
        ),
        (
            "watch audio.recording.inventory",
            "system.audio.recording.inventory",
            "system.audio.inventory",
        ),
        (
            "watch display.inventory",
            "system.display.inventory",
            "system.display.inventory",
        ),
        (
            "watch display.inventory",
            "system.display.inventory",
            "system.display.inventory",
        ),
        (
            "watch system.display.inventory",
            "system.display.inventory",
            "system.display.inventory",
        ),
        ("watch appearance", "system.appearance", "system.appearance"),
        ("watch clipboard", "system.clipboard", "system.clipboard"),
        (
            "watch clipboard.formats",
            "system.clipboard.formats",
            "system.clipboard",
        ),
        (
            "watch system.clipboard.formats",
            "system.clipboard.formats",
            "system.clipboard",
        ),
    ];

    for (cmd, expected_canonical, expected_bus) in cases {
        match parse_command_str(cmd).unwrap() {
            S2Command::Watch(spec) => {
                let ns = spec
                    .namespace
                    .as_ref()
                    .unwrap_or_else(|| panic!("expected namespace watch target for `{cmd}`"));
                assert_eq!(ns.canonical, expected_canonical, "for `{cmd}`");
                assert_eq!(ns.event_bus_namespace(), expected_bus, "for `{cmd}`");
            }
            other => panic!("expected Watch for `{cmd}`, got {other:?}"),
        }
    }

    // Full clause support (`where`, `select`, `every`, `within`, `take`, `changes_only`, `as`)
    let rich = match parse_command_str(
        "watch audio.playback.inventory where connected select name,volume every 250ms within 5s take 3 changes_only as ndjson",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(
        rich.namespace.as_ref().unwrap().canonical,
        "system.audio.playback.inventory"
    );
    assert!(rich.wire_query.filter.is_some());
    assert_eq!(
        rich.wire_query.select.as_deref(),
        Some(&["name".to_owned(), "volume".to_owned()][..])
    );
    assert_eq!(rich.interval, Duration::from_millis(250));
    assert_eq!(rich.within, Some(Duration::from_secs(5)));
    assert_eq!(rich.take, Some(3));
    assert!(rich.no_initial);
    assert_eq!(
        rich.output_format,
        Some(S2OutputFormat::Wire(WireFormat::Ndjson))
    );

    // `watch clipboard changes_only` & `watch appearance` control clauses + suffix syntax
    let clipboard =
        match parse_command_str("watch clipboard changes_only take 2 every 100ms").unwrap() {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
    assert_eq!(
        clipboard.namespace.as_ref().unwrap().canonical,
        "system.clipboard"
    );
    assert!(clipboard.no_initial);
    assert_eq!(clipboard.take, Some(2));
    assert_eq!(clipboard.interval, Duration::from_millis(100));

    let app = match parse_command_str(
        "appearance watch changes_only every 2s within 10s take 1 as cbor-seq",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(
        app.namespace.as_ref().unwrap().canonical,
        "system.appearance"
    );
    assert!(app.no_initial);
    assert_eq!(app.interval, Duration::from_secs(2));
    assert_eq!(app.within, Some(Duration::from_secs(10)));
    assert_eq!(app.take, Some(1));
    assert_eq!(
        app.output_format,
        Some(S2OutputFormat::Wire(WireFormat::CborSeq))
    );

    // `parse_namespace_watch_query_str` helper for Web `/api/watch`
    let web_spec =
        parse_namespace_watch_query_str("display.inventory", "where primary select name take 1")
            .unwrap();
    assert_eq!(
        web_spec.namespace.as_ref().unwrap().canonical,
        "system.display.inventory"
    );
    assert!(web_spec.wire_query.filter.is_some());
    assert_eq!(web_spec.take, Some(1));

    let non_watchable = parse_namespace_watch_query_str("clock.utc", "");
    assert!(matches!(non_watchable, Err(S2Error::Query { .. })));
}

#[tokio::test]
async fn stream_watch_tier0_namespaces_with_fixture_adapter() {
    use futures_util::StreamExt;

    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));

    // 1. `system.audio.inventory` with `where`, `select` (excluding `id`!), and `take`
    let audio_spec = match parse_command_str(
        "watch audio.inventory where connected select name,volume take 2 within 2s",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch, got {other:?}"),
    };
    let audio_events: Vec<_> = engine
        .watch(audio_spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(audio_events.len(), 2);
    for ev in &audio_events {
        assert_eq!(ev.domain, "system.audio.inventory");
        assert_eq!(ev.event, StreamEventKind::snapshot);
        assert!(!ev.key.is_empty(), "key must be extracted from `id`");
        assert!(ev.row.get("name").is_some());
        assert!(ev.row.get("volume").is_some());
        assert!(
            ev.row.get("id").is_none(),
            "injected key column must be stripped from projected row"
        );
    }

    // 2. `system.display.inventory` with `where primary` and `take 1`
    let disp_spec = match parse_command_str(
        "watch display.inventory where primary select name,width,height take 1 within 2s",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch, got {other:?}"),
    };
    let disp_events: Vec<_> = engine
        .watch(disp_spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(disp_events.len(), 1);
    assert_eq!(disp_events[0].domain, "system.display.inventory");
    assert_eq!(disp_events[0].event, StreamEventKind::snapshot);
    assert!(!disp_events[0].key.is_empty());
    assert!(disp_events[0].row.get("width").is_some());

    // 3. `system.appearance` subtree emits single keyed row `"system.appearance"`
    let app_spec = match parse_command_str("watch appearance take 1 within 2s").unwrap() {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch, got {other:?}"),
    };
    let app_events: Vec<_> = engine
        .watch(app_spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(app_events.len(), 1);
    assert_eq!(app_events[0].domain, "system.appearance");
    assert_eq!(app_events[0].key, "system.appearance");
    assert_eq!(app_events[0].row["theme"], "dark");

    // 4. `system.clipboard` emits `ClipboardMimeEntry` rows keyed by `mime`
    let clip_spec = match parse_command_str(
        "watch clipboard where kind=image select kind,bytes take 1 within 2s",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch, got {other:?}"),
    };
    assert!(matches!(
        engine.watch(clip_spec.clone()).next().await,
        Some(Err(S2Error::PolicyDenied(_)))
    ));
    let mut policy = engine.policy();
    policy.overrides.get_mut("system.clipboard").unwrap().stream = Some(TrustRing::Local);
    engine.set_policy(policy);
    let clip_events: Vec<_> = engine
        .watch(clip_spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(clip_events.len(), 1);
    assert_eq!(clip_events[0].domain, "system.clipboard");
    assert_eq!(clip_events[0].key, "image/png");
    assert_eq!(clip_events[0].row["bytes"], 4096);
    assert!(clip_events[0].row.get("mime").is_none());
}

#[tokio::test]
async fn stream_watch_namespace_os_pushed_deltas_via_wait_namespace_event() {
    use futures_util::StreamExt;
    use std::sync::Mutex;

    struct PushNamespaceAdapter {
        audio_polls: AtomicUsize,
        appearance_polls: AtomicUsize,
        waited_namespaces: Mutex<Vec<String>>,
    }

    impl HostAdapter for PushNamespaceAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for PushNamespaceAdapter {
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for PushNamespaceAdapter {
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for PushNamespaceAdapter {
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for PushNamespaceAdapter {
        fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }

        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for PushNamespaceAdapter {
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for PushNamespaceAdapter {}

    impl PackagesAdapter for PushNamespaceAdapter {}

    impl DesktopAdapter for PushNamespaceAdapter {
        fn wait_namespace_event(&self, namespace: &str, _timeout: Duration) -> bool {
            self.waited_namespaces
                .lock()
                .unwrap()
                .push(namespace.to_owned());
            true
        }

        fn namespace_audio_devices(&self) -> Result<Vec<s2_spec::AudioDeviceRecord>, S2Error> {
            let tick = self.audio_polls.fetch_add(1, Ordering::SeqCst);
            let mut devs = vec![s2_spec::AudioDeviceRecord {
                id: "speakers-realtek".into(),
                native_id: "spk-1".into(),
                name: "Realtek Speakers".into(),
                direction: AudioDirection::Playback,
                is_default: true,
                connected: true,
                volume: if tick == 0 { 0.5 } else { 0.8 },
                muted: false,
                channels: 2,
                layout: "stereo".into(),
                sample_rate_hz: 48_000,
            }];
            if tick == 0 {
                devs.push(s2_spec::AudioDeviceRecord {
                    id: "bt-headset".into(),
                    native_id: "bt-1".into(),
                    name: "Bluetooth Headset".into(),
                    direction: AudioDirection::Playback,
                    is_default: false,
                    connected: true,
                    volume: 0.7,
                    muted: false,
                    channels: 2,
                    layout: "stereo".into(),
                    sample_rate_hz: 48_000,
                });
            } else {
                devs.push(s2_spec::AudioDeviceRecord {
                    id: "usb-dac".into(),
                    native_id: "usb-1".into(),
                    name: "USB DAC".into(),
                    direction: AudioDirection::Playback,
                    is_default: false,
                    connected: true,
                    volume: 0.6,
                    muted: false,
                    channels: 2,
                    layout: "stereo".into(),
                    sample_rate_hz: 96_000,
                });
            }
            Ok(devs)
        }

        fn namespace_get(
            &self,
            path: &NamespacePath,
            mime_hint: Option<&str>,
        ) -> Result<NamespaceReadReport, S2Error> {
            if path.canonical == "system.appearance" {
                let tick = self.appearance_polls.fetch_add(1, Ordering::SeqCst);
                let mut entries = std::collections::BTreeMap::new();
                entries.insert(
                    "theme".into(),
                    serde_json::json!(if tick == 0 { "dark" } else { "light" }),
                );
                entries.insert("background.color".into(), serde_json::json!("#1e1e2e"));
                return Ok(NamespaceReadReport {
                    namespace: "system.appearance".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "mock/dwm".into(),
                    value: NamespaceValue::Subtree { entries },
                });
            }
            FixtureAdapter.namespace_get(path, mime_hint)
        }
    }

    impl MetaAdapter for PushNamespaceAdapter {
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for PushNamespaceAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    let mock = Arc::new(PushNamespaceAdapter {
        audio_polls: AtomicUsize::new(0),
        appearance_polls: AtomicUsize::new(0),
        waited_namespaces: Mutex::new(Vec::new()),
    });
    let engine = Arc::new(S2Engine::isolated(
        Arc::clone(&mock) as Arc<dyn SystemAdapter>
    ));

    // Audio devices `changes_only` detects `changed` (volume), `added` (usb-dac), `removed` (bt-headset)
    let audio_spec = match parse_command_str(
        "watch audio.playback.inventory changes_only take 3 every 5s within 2s",
    )
    .unwrap()
    {
        S2Command::Watch(spec) => spec,
        other => panic!("expected Watch, got {other:?}"),
    };
    let audio_events: Vec<_> = engine
        .watch(audio_spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(audio_events.len(), 3);
    let changed = audio_events
        .iter()
        .find(|e| e.event == StreamEventKind::changed)
        .expect("expected changed event");
    assert_eq!(changed.key, "speakers-realtek");
    assert_eq!(changed.changed_fields, vec!["volume".to_owned()]);
    assert!(
        audio_events
            .iter()
            .any(|e| e.event == StreamEventKind::added && e.key == "usb-dac")
    );
    assert!(
        audio_events
            .iter()
            .any(|e| e.event == StreamEventKind::removed && e.key == "bt-headset")
    );

    // Appearance `changes_only` detects theme dark -> light
    let app_spec =
        match parse_command_str("watch appearance changes_only take 1 every 5s within 2s").unwrap()
        {
            S2Command::Watch(spec) => spec,
            other => panic!("expected Watch, got {other:?}"),
        };
    let app_events: Vec<_> = engine
        .watch(app_spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(app_events.len(), 1);
    assert_eq!(app_events[0].event, StreamEventKind::changed);
    assert_eq!(app_events[0].key, "system.appearance");
    assert_eq!(app_events[0].changed_fields, vec!["theme".to_owned()]);
    assert_eq!(app_events[0].row["theme"], "light");

    let waited = mock.waited_namespaces.lock().unwrap().clone();
    assert!(waited.contains(&"system.audio.inventory".to_owned()));
    assert!(waited.contains(&"system.appearance".to_owned()));
}

#[cfg(feature = "media")]
#[tokio::test]
async fn audio_tap_hub_self_heals_on_device_invalidation_and_exits_on_fatal_error() {
    use std::sync::atomic::AtomicBool;

    struct SelfHealingAudioAdapter {
        attempts: Arc<AtomicUsize>,
        fatal_on_reattach: bool,
        immediate_eof: bool,
    }

    impl HostAdapter for SelfHealingAudioAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for SelfHealingAudioAdapter {
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for SelfHealingAudioAdapter {
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for SelfHealingAudioAdapter {
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for SelfHealingAudioAdapter {
        fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }

        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for SelfHealingAudioAdapter {
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for SelfHealingAudioAdapter {}

    impl PackagesAdapter for SelfHealingAudioAdapter {}

    impl DesktopAdapter for SelfHealingAudioAdapter {}

    impl MetaAdapter for SelfHealingAudioAdapter {
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for SelfHealingAudioAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
        fn start_audio_capture(
            &self,
            _device_key: Option<&str>,
            _direction: AudioDirection,
            tx: tokio::sync::broadcast::Sender<Arc<RawAudioChunk>>,
            stop: Arc<AtomicBool>,
        ) -> Result<(AudioCaptureInfo, std::thread::JoinHandle<()>), S2Error> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.immediate_eof {
                return Ok((
                    AudioCaptureInfo {
                        device_id: "silent".into(),
                        sample_rate_hz: 48000,
                        native_channels: 2,
                    },
                    std::thread::spawn(move || drop(tx)),
                ));
            }
            if attempt == 0 {
                let info = AudioCaptureInfo {
                    device_id: "bt-headset".into(),
                    sample_rate_hz: 48_000,
                    native_channels: 2,
                };
                let handle = std::thread::spawn(move || {
                    // Emit 4 chunks then exit prematurely (simulating AUDCLNT_E_DEVICE_INVALIDATED)
                    for _ in 0..4 {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        let _ = tx.send(Arc::new(RawAudioChunk {
                            device_id: "bt-headset".into(),
                            sample_rate_hz: 48_000,
                            native_channels: 2,
                            samples: vec![0.25; FFT_SIZE * 2],
                        }));
                        std::thread::sleep(Duration::from_millis(25));
                    }
                });
                return Ok((info, handle));
            }

            if self.fatal_on_reattach {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: "system.audio.playback.spectrum".into(),
                    host: "node-zero".into(),
                    reason: "audio subsystem permanently disabled".into(),
                    siblings: Vec::new(),
                });
            }

            if attempt == 1 {
                return Err(S2Error::AudioInterrupted("capture interrupted".into()));
            }

            let info = AudioCaptureInfo {
                device_id: "usb-dac-fallback".into(),
                sample_rate_hz: 44_100,
                native_channels: 2,
            };
            let handle = std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = tx.send(Arc::new(RawAudioChunk {
                        device_id: "usb-dac-fallback".into(),
                        sample_rate_hz: 44_100,
                        native_channels: 2,
                        samples: vec![0.35; FFT_SIZE * 2],
                    }));
                    std::thread::sleep(Duration::from_millis(15));
                }
            });
            Ok((info, handle))
        }
    }

    // 1. Recoverable invalidation -> re-attach succeeds on attempt #2 with new device_id
    let attempts = Arc::new(AtomicUsize::new(0));
    let adapter: Arc<dyn crate::MediaAdapter> = Arc::new(SelfHealingAudioAdapter {
        attempts: Arc::clone(&attempts),
        fatal_on_reattach: false,
        immediate_eof: false,
    });
    let hub = AudioTapHub::new();
    let mut sub = hub
        .subscribe_analyzed(&adapter, None, AudioDirection::Playback)
        .unwrap();
    assert_eq!(sub.info.device_id, "bt-headset");

    let mut seen_bt = false;
    let mut seen_fallback = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline && !(seen_bt && seen_fallback) {
        match tokio::time::timeout_at(deadline, sub.rx.recv()).await {
            Ok(Ok(frame)) => {
                if frame.device_id == "bt-headset" {
                    seen_bt = true;
                } else if frame.device_id == "usb-dac-fallback" {
                    assert_eq!(frame.sample_rate_hz, 44_100);
                    seen_fallback = true;
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                panic!("audio stream terminated prematurely instead of self-healing");
            }
            Err(_) => break,
        }
    }
    assert!(seen_bt, "expected frames from initial device `bt-headset`");
    assert!(
        seen_fallback,
        "expected continuous frames after self-healing re-attach to `usb-dac-fallback`"
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    drop(sub);
    assert_eq!(hub.active_tap_count(), 0);

    // An opened source can immediately close without producing any PCM.
    let silent_attempts = Arc::new(AtomicUsize::new(0));
    let silent: Arc<dyn crate::MediaAdapter> = Arc::new(SelfHealingAudioAdapter {
        attempts: silent_attempts.clone(),
        fatal_on_reattach: false,
        immediate_eof: true,
    });
    let mut sub = hub
        .subscribe_analyzed(&silent, None, AudioDirection::Playback)
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(4), sub.rx.recv()).await,
        Ok(Err(tokio::sync::broadcast::error::RecvError::Closed))
    ));
    assert_eq!(silent_attempts.load(Ordering::SeqCst), 6);
    drop(sub);

    // 2. Fatal CapabilityUnavailable on re-attach stops retrying immediately and closes rx
    let fatal_attempts = Arc::new(AtomicUsize::new(0));
    let fatal_adapter: Arc<dyn crate::MediaAdapter> = Arc::new(SelfHealingAudioAdapter {
        attempts: Arc::clone(&fatal_attempts),
        fatal_on_reattach: true,
        immediate_eof: false,
    });
    let fatal_hub = AudioTapHub::new();
    let mut fatal_sub = fatal_hub
        .subscribe_analyzed(&fatal_adapter, None, AudioDirection::Playback)
        .unwrap();
    let mut closed = false;
    let fatal_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < fatal_deadline {
        match tokio::time::timeout_at(fatal_deadline, fatal_sub.rx.recv()).await {
            Ok(Ok(_)) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                closed = true;
                break;
            }
            Err(_) => break,
        }
    }
    assert!(
        closed,
        "fatal re-attach error must close subscriber stream cleanly"
    );
    assert_eq!(
        fatal_attempts.load(Ordering::SeqCst),
        2,
        "fatal CapabilityUnavailable must stop retrying after first re-attach failure"
    );
}

#[test]
fn system_events_parse_watch_and_proto_schema() {
    let cmd1 = parse_command_str(
        "watch system.events where category=audio.inventory and (event=connect or event=disconnect)",
    )
    .expect("parse watch system.events");
    match cmd1 {
        S2Command::Watch(spec) => {
            let ns = spec.namespace.expect("namespace target");
            assert_eq!(ns.canonical, "system.events");
            assert_eq!(ns.codec_entity(), Some("system.events"));
            assert_eq!(ns.policy_namespace(), "system.events");
            assert_eq!(spec.interval, std::time::Duration::from_secs(1));
            assert!(spec.wire_query.filter.is_some());
        }
        other => panic!("expected Watch command, got {other:?}"),
    }

    let cmd2 = parse_command_str(
        "watch events where category in (audio.inventory, display.monitor) as cbor-seq",
    )
    .expect("parse watch events with in-list and cbor-seq");
    match cmd2 {
        S2Command::Watch(spec) => {
            let ns = spec.namespace.expect("namespace target");
            assert_eq!(ns.canonical, "system.events");
            assert_eq!(ns.codec_entity(), Some("system.events"));
            assert_eq!(
                spec.output_format,
                Some(S2OutputFormat::Wire(WireFormat::CborSeq))
            );
            assert!(spec.wire_query.filter.is_some());
        }
        other => panic!("expected Watch command, got {other:?}"),
    }

    let spec3 = parse_namespace_watch_query_str(
        "events",
        "where category=audio.inventory select ts_ms,category,event,target,detail take 2 within 5s",
    )
    .expect("parse_namespace_watch_query_str for event moniker");
    assert_eq!(
        spec3.namespace.as_ref().map(|n| n.canonical.as_str()),
        Some("system.events")
    );
    assert_eq!(spec3.take, Some(2));
    assert_eq!(spec3.within, Some(std::time::Duration::from_secs(5)));
    assert_eq!(
        spec3.wire_query.select,
        Some(vec![
            "ts_ms".into(),
            "category".into(),
            "event".into(),
            "target".into(),
            "detail".into(),
        ])
    );

    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    let proto = engine
        .proto_schema("events")
        .expect("proto schema for events");
    assert!(proto.contains("syntax = \"proto3\";"));
    assert!(proto.contains("message SystemEventRecord"));
    assert!(proto.contains("SystemEventRecordBatch"));
    assert!(proto.contains("string category"));
    assert!(proto.contains("string event"));
    assert!(proto.contains("string target"));
    assert!(proto.contains("string detail"));
    assert!(proto.contains("string source"));
}

#[tokio::test]
async fn system_events_stream_filters_os_push_events_with_low_latency_and_take() {
    use futures_util::StreamExt;
    use s2_spec::{StreamEventKind, SystemEventRecord};
    use std::time::{Duration, Instant};

    struct MockOsEventsAdapter {
        tx: tokio::sync::broadcast::Sender<SystemEventRecord>,
    }

    impl HostAdapter for MockOsEventsAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for MockOsEventsAdapter {
        fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for MockOsEventsAdapter {
        fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for MockOsEventsAdapter {
        fn devices(
            &self,
        ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for MockOsEventsAdapter {
        fn services(
            &self,
            point_key: Option<&str>,
        ) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }

        fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for MockOsEventsAdapter {
        fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for MockOsEventsAdapter {}

    impl PackagesAdapter for MockOsEventsAdapter {}

    impl DesktopAdapter for MockOsEventsAdapter {}

    impl MetaAdapter for MockOsEventsAdapter {
        fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }

        fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
            FixtureAdapter.namespace_capabilities()
        }

        fn subscribe_system_events(
            &self,
        ) -> Option<tokio::sync::broadcast::Receiver<SystemEventRecord>> {
            Some(self.tx.subscribe())
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for MockOsEventsAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    let (tx, _) = tokio::sync::broadcast::channel(32);
    let adapter = Arc::new(MockOsEventsAdapter { tx: tx.clone() });
    let engine = Arc::new(S2Engine::isolated(adapter));

    let spec = match parse_command_str(
        "watch system.events where category=audio.inventory and (event=connect or event=disconnect) select ts_ms,category,event,target,detail take 2 within 2s",
    )
    .unwrap()
    {
        S2Command::Watch(s) => s,
        other => panic!("expected Watch, got {other:?}"),
    };

    let mut stream = stream_watch(Arc::clone(&engine), spec);

    // Both selections share one pump. Wait for its initial inventory before timing
    // delivery so thread-pool startup and timer scheduling are outside the budget.
    // Verify unfiltered `watch events take 1` emits only the single lightweight `ready` event
    // (no initial snapshot flood of fixture services/devices/sockets).
    let ready_spec = match parse_command_str("watch events take 1 within 1s").unwrap() {
        S2Command::Watch(s) => s,
        other => panic!("expected Watch, got {other:?}"),
    };
    let mut ready_stream = stream_watch(Arc::clone(&engine), ready_spec);
    let ready_ev = ready_stream
        .next()
        .await
        .expect("ready event")
        .expect("ready event ok");
    assert_eq!(ready_ev.event, StreamEventKind::snapshot);
    assert_eq!(ready_ev.row["category"], "system");
    assert_eq!(ready_ev.row["event"], "ready");
    assert_eq!(ready_ev.row["target"], "system.events");
    assert!(ready_stream.next().await.is_none());
    assert_eq!(tx.receiver_count(), 1);

    // Push connect, volume (filtered out), and disconnect directly into the live channel.
    let started = Instant::now();
    tx.send(SystemEventRecord {
        id: "aud-1".into(),
        ts_ms: 1_700_000_000_001,
        category: "audio.inventory".into(),
        event: "connect".into(),
        target: "bt-headset".into(),
        detail: "Sony WH-1000XM5 connected".into(),
        source: "win32/mmdevice".into(),
    })
    .expect("live OS event subscriber");
    tx.send(SystemEventRecord {
        id: "aud-2".into(),
        ts_ms: 1_700_000_000_002,
        category: "audio.inventory".into(),
        event: "volume".into(),
        target: "bt-headset".into(),
        detail: "volume=0.80".into(),
        source: "win32/mmdevice".into(),
    })
    .expect("live OS event subscriber");
    tx.send(SystemEventRecord {
        id: "aud-3".into(),
        ts_ms: 1_700_000_000_003,
        category: "audio.inventory".into(),
        event: "disconnect".into(),
        target: "bt-headset".into(),
        detail: "Sony WH-1000XM5 disconnected".into(),
        source: "win32/mmdevice".into(),
    })
    .expect("live OS event subscriber");

    let mut collected = Vec::new();
    while let Some(item) = stream.next().await {
        collected.push(item.expect("stream event ok"));
    }
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_millis(50),
        "expected real-time OS-push delivery < 50ms, took {elapsed:?}"
    );
    assert_eq!(collected.len(), 2, "expected exact take=2 events");

    assert_eq!(collected[0].domain, "system.events");
    assert_eq!(collected[0].event, StreamEventKind::added);
    assert_eq!(collected[0].key, "aud-1");
    assert_eq!(collected[0].row["category"], "audio.inventory");
    assert_eq!(collected[0].row["event"], "connect");
    assert_eq!(collected[0].row["target"], "bt-headset");
    assert!(
        collected[0].row.get("source").is_none(),
        "select should omit unselected fields"
    );

    assert_eq!(collected[1].domain, "system.events");
    assert_eq!(collected[1].event, StreamEventKind::added);
    assert_eq!(collected[1].key, "aud-3");
    assert_eq!(collected[1].row["category"], "audio.inventory");
    assert_eq!(collected[1].row["event"], "disconnect");
    assert_eq!(collected[1].row["target"], "bt-headset");
}

#[tokio::test]
async fn system_events_reconciles_live_diffs_without_initial_flood_and_recovers_lag() {
    use futures_util::StreamExt;
    use s2_spec::{AudioDeviceRecord, ServiceStatus, StreamEventKind, SystemEventRecord};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    struct MutatingReconcileAdapter {
        flipped: Arc<AtomicBool>,
    }

    impl HostAdapter for MutatingReconcileAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for MutatingReconcileAdapter {
        fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for MutatingReconcileAdapter {
        fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for MutatingReconcileAdapter {
        fn devices(
            &self,
        ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for MutatingReconcileAdapter {
        fn services(
            &self,
            point_key: Option<&str>,
        ) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
            let mut svcs = FixtureAdapter.services(point_key)?;
            if self.flipped.load(Ordering::SeqCst)
                && let Some(spooler) = svcs.iter_mut().find(|s| s.id == "Spooler")
            {
                spooler.status = ServiceStatus::up;
                spooler.pid = Some(9999);
            }
            Ok(svcs)
        }

        fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for MutatingReconcileAdapter {
        fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for MutatingReconcileAdapter {}

    impl PackagesAdapter for MutatingReconcileAdapter {}

    impl DesktopAdapter for MutatingReconcileAdapter {
        fn namespace_display_monitors(
            &self,
        ) -> Result<Vec<s2_spec::DisplayMonitorRecord>, S2Error> {
            FixtureAdapter.namespace_display_monitors()
        }

        fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
            let mut devs = FixtureAdapter.namespace_audio_devices()?;
            if self.flipped.load(Ordering::SeqCst)
                && let Some(cam) = devs.iter_mut().find(|d| d.id == "webcam-mic")
            {
                cam.connected = true;
            }
            Ok(devs)
        }
    }

    impl MetaAdapter for MutatingReconcileAdapter {
        fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }

        fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
            FixtureAdapter.namespace_capabilities()
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for MutatingReconcileAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    let flipped = Arc::new(AtomicBool::new(false));
    let engine = Arc::new(S2Engine::isolated(Arc::new(MutatingReconcileAdapter {
        flipped: Arc::clone(&flipped),
    })));

    let spec = match parse_command_str(
        "watch events where category in (service, audio.inventory) every 250ms take 2 within 2s",
    )
    .unwrap()
    {
        S2Command::Watch(s) => s,
        other => panic!("expected Watch, got {other:?}"),
    };

    let mut stream = stream_watch(Arc::clone(&engine), spec);
    let flip_bg = Arc::clone(&flipped);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        flip_bg.store(true, Ordering::SeqCst);
    });

    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("reconciled event ok"));
    }

    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.event == StreamEventKind::added));
    assert!(
        events.iter().any(|e| {
            e.row["category"] == "service"
                && e.row["event"] == "started"
                && e.row["target"] == "Spooler"
        }),
        "expected Spooler service started transition, got {events:?}"
    );
    assert!(
        events.iter().any(|e| {
            e.row["category"] == "audio.inventory"
                && e.row["event"] == "connect"
                && e.row["target"] == "webcam-mic"
        }),
        "expected fallback audio.inventory connect transition, got {events:?}"
    );

    // Verify broadcast RecvError::Lagged(_) is gracefully skipped instead of failing the stream.
    struct LaggingEventsAdapter {
        tx: tokio::sync::broadcast::Sender<SystemEventRecord>,
    }
    impl HostAdapter for LaggingEventsAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for LaggingEventsAdapter {
        fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for LaggingEventsAdapter {
        fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for LaggingEventsAdapter {
        fn devices(
            &self,
        ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for LaggingEventsAdapter {
        fn services(&self, k: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
            FixtureAdapter.services(k)
        }

        fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for LaggingEventsAdapter {
        fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for LaggingEventsAdapter {}

    impl PackagesAdapter for LaggingEventsAdapter {}

    impl DesktopAdapter for LaggingEventsAdapter {}

    impl MetaAdapter for LaggingEventsAdapter {
        fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }

        fn subscribe_system_events(
            &self,
        ) -> Option<tokio::sync::broadcast::Receiver<SystemEventRecord>> {
            Some(self.tx.subscribe())
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for LaggingEventsAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    let (lag_tx, _) = tokio::sync::broadcast::channel(2);
    let lag_engine = Arc::new(S2Engine::isolated(Arc::new(LaggingEventsAdapter {
        tx: lag_tx.clone(),
    })));
    let lag_spec = match parse_command_str(
        "watch events where category=appearance changes_only take 1 within 1s",
    )
    .unwrap()
    {
        S2Command::Watch(s) => s,
        other => panic!("expected Watch, got {other:?}"),
    };
    let mut lag_stream = stream_watch(lag_engine, lag_spec);
    // Overflow channel capacity (2) before first poll to trigger RecvError::Lagged.
    for i in 0..5u64 {
        let _ = lag_tx.send(SystemEventRecord {
            id: format!("app-{i}"),
            ts_ms: 1_700_000_000_100 + i,
            category: "appearance".into(),
            event: "theme_changed".into(),
            target: "system.appearance.theme".into(),
            detail: format!("dark-{i}"),
            source: "win32/registry".into(),
        });
    }
    let recovered = lag_stream
        .next()
        .await
        .expect("should recover after Lagged")
        .expect("recovered event ok");
    assert_eq!(recovered.row["category"], "appearance");
    assert_eq!(recovered.row["event"], "theme_changed");
}

#[test]
fn s2_04_capability_reconciliation_unifies_describe_capabilities_setup_and_card() {
    use s2_spec::{
        CapabilityAvailability, CapabilityStatus, ElevationLevel, SetupCheckItem, SetupItemStatus,
        display_namespace_descriptors, wave1_namespace_descriptors,
    };

    struct ReconcileFixtureAdapter {
        setup_calls: AtomicUsize,
    }

    impl HostAdapter for ReconcileFixtureAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }

        fn setup_check(&self) -> Result<SetupReport, S2Error> {
            self.setup_calls.fetch_add(1, Ordering::AcqRel);
            let info = self.info();
            let facts = self.host_facts()?;
            Ok(SetupReport::from_items(
                facts.hostname,
                facts.os_family,
                facts.os_version,
                "systemd".into(),
                info.adapter_id,
                info.caller_user,
                info.elevation == ElevationLevel::elevated,
                vec![
                    SetupCheckItem {
                        id: "media.ffmpeg".into(),
                        category: SetupCategory::media_desktop,
                        title: "Install ffmpeg for display/media capture".into(),
                        status: SetupItemStatus::optional,
                        requires_elevation: false,
                        elevation_tool: String::new(),
                        impact_without: "Basic capture only".into(),
                        unlocks: "Display H.264 stream encoding".into(),
                        detected_detail: "ffmpeg missing".into(),
                        native_commands: Vec::new(),
                        config_snippet: None,
                        auto_applicable: false,
                    },
                    SetupCheckItem {
                        id: "priv.sudo".into(),
                        category: SetupCategory::privileges,
                        title: "Configure sudo elevation".into(),
                        status: SetupItemStatus::action_needed,
                        requires_elevation: true,
                        elevation_tool: "sudo".into(),
                        impact_without: "Read-only telemetry works".into(),
                        unlocks: "Privileged host actions".into(),
                        detected_detail: "standard user".into(),
                        native_commands: vec!["visudo".into()],
                        config_snippet: None,
                        auto_applicable: false,
                    },
                    SetupCheckItem {
                        id: "clipboard.wl".into(),
                        category: SetupCategory::media_desktop,
                        title: "Clipboard helper".into(),
                        status: SetupItemStatus::satisfied,
                        requires_elevation: false,
                        elevation_tool: String::new(),
                        impact_without: String::new(),
                        unlocks: "Clipboard access".into(),
                        detected_detail: "wl-clipboard installed".into(),
                        native_commands: Vec::new(),
                        config_snippet: None,
                        auto_applicable: false,
                    },
                ],
            ))
        }
    }

    impl ComputeAdapter for ReconcileFixtureAdapter {
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for ReconcileFixtureAdapter {
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for ReconcileFixtureAdapter {
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for ReconcileFixtureAdapter {
        fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }

        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for ReconcileFixtureAdapter {
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for ReconcileFixtureAdapter {}

    impl PackagesAdapter for ReconcileFixtureAdapter {}

    impl DesktopAdapter for ReconcileFixtureAdapter {}

    impl MetaAdapter for ReconcileFixtureAdapter {
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }

        fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
            let mut caps = wave1_namespace_descriptors(
                "linux/audio-none",
                "linux/unsupported-appearance",
                "linux/timedatectl",
                "linux/wl-clipboard",
            );
            caps.extend(display_namespace_descriptors("fixture/display"));
            for d in &mut caps {
                if d.namespace.starts_with("system.display")
                    || d.namespace.starts_with("system.audio")
                {
                    d.availability.session_available = Some(false);
                }
                if d.namespace.starts_with("system.appearance") {
                    d.availability.implemented = false;
                    d.backend = "fixture/appearance".into();
                }
            }
            caps.push(NamespaceDescriptor {
                actions: vec![],
                ops: Vec::new(),
                namespace: "system.power.reboot".into(),
                monikers: "power".into(),
                kind: NamespaceKind::Action,
                access: NamespaceAccess::Exec,
                sensitivity: NamespaceSensitivity::Privileged,
                exposure: String::new(),
                availability: CapabilityAvailability::available(),
                value_type: "action".into(),
                backend: "linux/logind".into(),
                summary: "Reboot host".into(),
                elevation_required: true,
                example: "s2 power plan reboot".into(),
                params: Vec::new(),
                item_properties: Vec::new(),
            });
            caps
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for ReconcileFixtureAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    let adapter = Arc::new(ReconcileFixtureAdapter {
        setup_calls: AtomicUsize::new(0),
    });
    let engine = S2Engine::isolated(Arc::clone(&adapter) as Arc<dyn SystemAdapter>);

    // 1. Reconciled capabilities list (`s2 capability.inventory`)
    let caps_resp = engine.execute_str("system.capability.inventory").unwrap();
    let rows = match caps_resp {
        S2Response::QueryResult { rows, .. } => rows,
        other => panic!("expected QueryResult, got {other:?}"),
    };
    let row_by_ns = |ns: &str| -> &Value {
        rows.iter()
            .find(|r| r["namespace"] == ns)
            .unwrap_or_else(|| panic!("missing capability row `{ns}`"))
    };

    // Display on headless backend -> SessionUnavailable + linked `media.ffmpeg`
    let disp_row = row_by_ns("system.display.capture");
    #[cfg(feature = "media")]
    assert_eq!(disp_row["status"], "session_unavailable");
    #[cfg(not(feature = "media"))]
    assert_eq!(disp_row["status"], "unsupported");
    assert_eq!(disp_row["session_available"], false);
    assert_eq!(disp_row["setup_item_id"], "media.ffmpeg");
    assert!(disp_row["unavailable_reason"].is_string());

    // Describe agrees identically with capabilities row
    let disp_desc = engine
        .describe_namespace(&NamespacePath::parse("display.capture").unwrap())
        .unwrap();
    #[cfg(feature = "media")]
    assert_eq!(
        disp_desc.availability.status,
        CapabilityStatus::SessionUnavailable
    );
    #[cfg(not(feature = "media"))]
    assert_eq!(disp_desc.availability.status, CapabilityStatus::Unsupported);
    assert_eq!(disp_desc.availability.session_available, Some(false));
    assert_eq!(
        disp_desc.availability.setup_item_id.as_deref(),
        Some("media.ffmpeg")
    );
    assert_eq!(disp_desc.backend, disp_row["backend"].as_str().unwrap());

    // Missing audio backend cannot establish physical absence.
    let audio_desc = engine
        .describe_namespace(&NamespacePath::parse("audio.playback.volume").unwrap())
        .unwrap();
    let audio_row = row_by_ns("system.audio.playback.volume");
    assert_eq!(
        audio_desc.availability.status,
        CapabilityStatus::SessionUnavailable
    );
    assert_eq!(audio_desc.availability.hardware_present, None);
    assert_eq!(audio_row["status"], "session_unavailable");

    // Appearance with `unsupported` backend -> Unsupported
    let app_desc = engine
        .describe_namespace(&NamespacePath::parse("appearance.theme").unwrap())
        .unwrap();
    let app_row = row_by_ns("system.appearance.theme");
    assert_eq!(app_desc.availability.status, CapabilityStatus::Unsupported);
    assert!(!app_desc.availability.implemented);
    assert_eq!(app_row["status"], "unsupported");

    // Explicitly lock `system.power.reboot` to `run=off` to test PermissionDenied + setup link reconciliation
    let mut restricted_policy = engine.policy();
    restricted_policy.overrides.insert(
        "system.power.reboot".into(),
        s2_spec::NamespaceRule {
            run: Some(TrustRing::Off),
            ..Default::default()
        },
    );
    engine.set_policy(restricted_policy);
    let cap_rows: Vec<serde_json::Value> =
        match engine.execute_str("system.capability.inventory").unwrap() {
            S2Response::QueryResult { rows, .. } => rows,
            other => panic!("expected capabilities QueryResult, got {other:?}"),
        };
    let row_by_ns = |ns: &str| -> serde_json::Value {
        cap_rows
            .iter()
            .find(|r| r["namespace"].as_str() == Some(ns))
            .cloned()
            .unwrap_or_else(|| panic!("missing capability row `{ns}`"))
    };

    // Power reboot (`run=off` policy + elevation_required) -> PermissionDenied + linked `priv.sudo`
    let reboot_desc = engine
        .describe_namespace(&NamespacePath::parse("power.reboot").unwrap())
        .unwrap();
    let reboot_row = row_by_ns("system.power.reboot");
    assert_eq!(
        reboot_desc.availability.status,
        CapabilityStatus::PermissionDenied
    );
    assert!(!reboot_desc.availability.caller_permitted);
    assert_eq!(
        reboot_desc.availability.setup_item_id.as_deref(),
        Some("priv.sudo")
    );
    assert_eq!(reboot_row["status"], "permission_denied");
    assert_eq!(reboot_row["caller_permitted"], false);
    assert_eq!(reboot_row["setup_item_id"], "priv.sudo");

    // Clipboard has satisfied setup item -> Available and setup_item_id MUST NOT be set!
    let clip_desc = engine
        .describe_namespace(&NamespacePath::parse("clipboard").unwrap())
        .unwrap();
    let clip_row = row_by_ns("system.clipboard");
    assert_eq!(clip_desc.availability.status, CapabilityStatus::Available);
    assert_eq!(clip_desc.availability.setup_item_id, None);
    assert_eq!(clip_row["status"], "available");
    assert!(clip_row.get("setup_item_id").is_none() || clip_row["setup_item_id"].is_null());

    // Remote Mesh caller evaluating clipboard sees PermissionDenied!
    let remote_clip = engine
        .describe_namespace_for_caller(
            &NamespacePath::parse("clipboard").unwrap(),
            TrustRing::Mesh,
            false,
        )
        .unwrap();
    assert_eq!(
        remote_clip.availability.status,
        CapabilityStatus::PermissionDenied
    );
    assert!(!remote_clip.availability.caller_permitted);

    // MachineCard MUST NOT advertise unavailable subsystems (`system.display`, `system.audio`,
    // `system.appearance`, `system.power`), while advertising available ones (`system.clock`, `system.clipboard`)!
    let card = match engine.execute_str("card").unwrap() {
        S2Response::Card(c) => c,
        other => panic!("expected Card, got {other:?}"),
    };
    let advertised: Vec<&str> = card.caps.iter().map(String::as_str).collect();
    assert!(advertised.contains(&"system.clock"), "caps={:?}", card.caps);
    assert!(
        advertised.contains(&"system.clipboard"),
        "caps={:?}",
        card.caps
    );
    assert!(
        !advertised.contains(&"system.display"),
        "caps={:?}",
        card.caps
    );
    assert!(
        !advertised.contains(&"system.audio"),
        "caps={:?}",
        card.caps
    );
    assert!(
        !advertised.contains(&"system.appearance"),
        "caps={:?}",
        card.caps
    );
    assert!(
        !advertised.contains(&"system.power"),
        "caps={:?}",
        card.caps
    );

    // Setup was strictly read-only inspection (probed, never auto-applied).
    assert!(adapter.setup_calls.load(Ordering::Acquire) >= 1);
}

#[cfg(feature = "fleet")]
#[test]
fn s2_04_mixed_boolean_vram_pruning_and_coverage_safety() {
    use s2_spec::{CardHealth, CardTrust, CoverageState, RawMemoryPoolAtom};

    fn mk_card(id: &str, vram_mb: u64, gpu: &str, coverage: CoverageState) -> MachineCard {
        MachineCard {
            id: id.into(),
            address: "192.168.1.10".into(),
            port: 7722,
            os: "linux".into(),
            distro: "Debian 13".into(),
            arch: "x86_64".into(),
            init: "systemd".into(),
            mode: CardMode::Ro,
            cpu_brand: "Test CPU".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            dram_mb: 16_384,
            gpu: gpu.into(),
            vram_mb,
            storage_gb: 512,
            storage_buses: vec!["nvme".into()],
            caps: vec!["procfs".into(), "systemd".into()],
            health: CardHealth::Ok,
            anomalies: 0,
            coverage,
            trust: CardTrust::Ambient,
            https_url: String::new(),
        }
    }

    struct PruningTestFleet {
        cards: Vec<MachineCard>,
    }

    impl FleetProvider for PruningTestFleet {
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            Ok(self.cards.clone())
        }
        fn remote_exec(&self, _peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
            unreachable!("should dispatch structured ResourceWireQuery")
        }
        fn supports_wire_query(&self) -> bool {
            true
        }
        fn remote_wire_query(
            &self,
            peer: &MachineCard,
            req: &ResourceWireQuery,
        ) -> Result<S2Response, (FleetFailureKind, String)> {
            let mut pools = vec![MemoryPool::from_atom(RawMemoryPoolAtom {
                id: format!("dram-{}", peer.id),
                name: "DRAM".into(),
                medium: s2_spec::MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: peer.dram_mb,
                used_mb: 4096,
                available_mb: peer.dram_mb.saturating_sub(4096),
            })];
            if peer.vram_mb > 0 {
                pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                    id: format!("vram-{}", peer.id),
                    name: "VRAM".into(),
                    medium: s2_spec::MemoryMedium::vram,
                    adapter: peer.gpu.clone(),
                    total_mb: peer.vram_mb,
                    used_mb: 1024,
                    available_mb: peer.vram_mb.saturating_sub(1024),
                }));
            }
            finish_wire_query(
                ResourcePath::COMPUTE_MEMORY_INVENTORY,
                Archetype::pool_and_claims,
                &pools,
                req.wire_query.clone(),
                req.details,
            )
            .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
        }
    }

    let fleet = Arc::new(PruningTestFleet {
        cards: vec![
            mk_card(
                "gpu-confirmed",
                24_576,
                "RTX 4090",
                CoverageState::Available,
            ),
            mk_card("cpu-only-confirmed", 0, "none", CoverageState::Available),
            mk_card(
                "unmeasured-gpu",
                0,
                "AMD Radeon RX 7900 XTX",
                CoverageState::Available,
            ),
            mk_card("partial-coverage", 0, "none", CoverageState::Partial),
            mk_card("stale-coverage", 0, "none", CoverageState::Stale),
        ],
    });
    let engine = S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), fleet);

    // Queries that MUST NOT prune ANY peer (even cpu-only-confirmed!)
    for non_pruning_cmd in [
        "fleet/all system.compute.memory.inventory where medium=vram or medium=dram",
        "fleet/all system.compute.memory.inventory where not medium=vram",
        "fleet/all system.compute.memory.inventory where not (medium=vram and available_mb lt 4096)",
    ] {
        match engine.execute_str(non_pruning_cmd).unwrap() {
            S2Response::FleetResult {
                queried_hosts,
                skipped_hosts,
                peer_outcomes,
                ..
            } => {
                assert_eq!(
                    queried_hosts.len(),
                    5,
                    "`{non_pruning_cmd}` must NOT prune any peer, skipped={skipped_hosts:?}"
                );
                assert!(
                    skipped_hosts.is_empty(),
                    "`{non_pruning_cmd}` skipped={skipped_hosts:?}"
                );
                assert_eq!(peer_outcomes.len(), 5);
            }
            other => panic!("expected FleetResult for `{non_pruning_cmd}`, got {other:?}"),
        }
    }

    // Queries that MUST prune ONLY `cpu-only-confirmed` (never partial, stale, or unmeasured GPU!)
    for pruning_cmd in [
        "fleet/all system.compute.memory.inventory where medium=vram and available_mb ge 4096",
        "fleet/all system.compute.memory.inventory where not (medium ne vram)",
    ] {
        match engine.execute_str(pruning_cmd).unwrap() {
            S2Response::FleetResult {
                queried_hosts,
                skipped_hosts,
                peer_outcomes,
                failures,
                ..
            } => {
                assert!(failures.is_empty());
                assert_eq!(
                    skipped_hosts,
                    vec!["cpu-only-confirmed"],
                    "`{pruning_cmd}` must prune ONLY conclusively confirmed cpu-only peer"
                );
                assert_eq!(
                    queried_hosts,
                    vec![
                        "gpu-confirmed",
                        "unmeasured-gpu",
                        "partial-coverage",
                        "stale-coverage",
                    ]
                );
                assert_eq!(peer_outcomes.len(), 5);
                let skipped_outcome = peer_outcomes
                    .iter()
                    .find(|o| o.host == "cpu-only-confirmed")
                    .unwrap();
                assert_eq!(skipped_outcome.status, FleetPeerStatus::SkippedByCapability);
                assert!(skipped_outcome.skip_reason.is_some());

                // Empty result from `unmeasured-gpu` is Queried with row_count=Some(0), NOT Failed!
                let empty_outcome = peer_outcomes
                    .iter()
                    .find(|o| o.host == "unmeasured-gpu")
                    .unwrap();
                assert_eq!(empty_outcome.status, FleetPeerStatus::Queried);
                assert_eq!(empty_outcome.row_count, Some(0));
            }
            other => panic!("expected FleetResult for `{pruning_cmd}`, got {other:?}"),
        }
    }
}

#[cfg(feature = "fleet")]
#[test]
fn s2_04_bounded_fleet_fanout_respects_max_concurrency_and_order() {
    use s2_spec::{CardHealth, CardTrust, CoverageState};

    struct ConcurrencyMeasuringFleet {
        cards: Vec<MachineCard>,
        inflight: AtomicUsize,
        peak: AtomicUsize,
    }

    impl FleetProvider for ConcurrencyMeasuringFleet {
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            Ok(self.cards.clone())
        }
        fn remote_exec(&self, _peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
            unreachable!("uses wire_query")
        }
        fn supports_wire_query(&self) -> bool {
            true
        }
        fn remote_wire_query(
            &self,
            peer: &MachineCard,
            _req: &ResourceWireQuery,
        ) -> Result<S2Response, (FleetFailureKind, String)> {
            let active = self.inflight.fetch_add(1, Ordering::AcqRel) + 1;
            self.peak.fetch_max(active, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(25));
            self.inflight.fetch_sub(1, Ordering::AcqRel);
            Ok(S2Response::ScalarCount {
                domain: "system.compute.memory.inventory".into(),
                count: peer.cpu_cores,
            })
        }
    }

    let cards: Vec<MachineCard> = (0..20)
        .map(|i| MachineCard {
            id: format!("node-{i:02}"),
            address: format!("192.168.1.{}", 10 + i),
            port: 7722,
            os: "linux".into(),
            distro: "Debian".into(),
            arch: "x86_64".into(),
            init: "systemd".into(),
            mode: CardMode::Ro,
            cpu_brand: "CPU".into(),
            cpu_cores: (i + 1) as u64,
            cpu_threads: 8,
            dram_mb: 8_192,
            gpu: "none".into(),
            vram_mb: 0,
            storage_gb: 256,
            storage_buses: vec!["nvme".into()],
            caps: vec!["procfs".into()],
            health: CardHealth::Ok,
            anomalies: 0,
            coverage: CoverageState::Available,
            trust: CardTrust::Ambient,
            https_url: String::new(),
        })
        .collect();

    let fleet = Arc::new(ConcurrencyMeasuringFleet {
        cards,
        inflight: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    });
    let engine = S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::clone(&fleet) as Arc<dyn FleetProvider>,
    );

    let resp = engine
        .execute_str("fleet/all system.compute.memory.inventory count")
        .unwrap();
    match resp {
        S2Response::FleetResult {
            queried_hosts,
            results,
            failures,
            peer_outcomes,
            ..
        } => {
            assert!(failures.is_empty());
            assert_eq!(queried_hosts.len(), 20);
            assert_eq!(results.len(), 20);
            assert_eq!(peer_outcomes.len(), 20);
            let expected_order: Vec<String> = (0..20).map(|i| format!("node-{i:02}")).collect();
            assert_eq!(queried_hosts, expected_order);
            let result_hosts: Vec<String> = results.iter().map(|r| r.host.clone()).collect();
            assert_eq!(result_hosts, expected_order);
        }
        other => panic!("expected FleetResult, got {other:?}"),
    }

    let peak = fleet.peak.load(Ordering::Acquire);
    assert!(
        peak <= DEFAULT_FLEET_MAX_CONCURRENCY,
        "peak concurrency {peak} exceeded DEFAULT_FLEET_MAX_CONCURRENCY ({DEFAULT_FLEET_MAX_CONCURRENCY})"
    );
    assert!(peak >= 2, "expected concurrent fan-out (peak={peak})");
}

#[cfg(feature = "fleet")]
#[test]
fn s2_04_per_host_vs_global_ordering_limits_aggregation_and_rejections() {
    use s2_spec::{CardHealth, CardTrust, CoverageState, RawMemoryPoolAtom};

    struct OrderingFleet;

    impl FleetProvider for OrderingFleet {
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            let mk = |id: &str| MachineCard {
                id: id.into(),
                address: "127.0.0.1".into(),
                port: 7722,
                os: "linux".into(),
                distro: "Debian".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "CPU".into(),
                cpu_cores: 8,
                cpu_threads: 16,
                dram_mb: 32_768,
                gpu: "GPU".into(),
                vram_mb: 16_384,
                storage_gb: 512,
                storage_buses: vec!["nvme".into()],
                caps: vec!["procfs".into()],
                health: CardHealth::Ok,
                anomalies: 0,
                coverage: CoverageState::Available,
                trust: CardTrust::Ambient,
                https_url: String::new(),
            };
            // Intentionally unsorted discovery order (`peer-b` before `peer-a`) to verify tie-break determinism!
            Ok(vec![mk("peer-b"), mk("peer-a"), mk("peer-c")])
        }
        fn remote_exec(&self, _peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
            unreachable!("uses wire_query")
        }
        fn supports_wire_query(&self) -> bool {
            true
        }
        fn remote_wire_query(
            &self,
            peer: &MachineCard,
            req: &ResourceWireQuery,
        ) -> Result<S2Response, (FleetFailureKind, String)> {
            let pools = match peer.id.as_str() {
                "peer-a" => vec![
                    MemoryPool::from_atom(RawMemoryPoolAtom {
                        id: "a-tie".into(),
                        name: "A Tie".into(),
                        medium: s2_spec::MemoryMedium::vram,
                        adapter: "gpu-a".into(),
                        total_mb: 16_384,
                        used_mb: 4_384,
                        available_mb: 12_000,
                    }),
                    MemoryPool::from_atom(RawMemoryPoolAtom {
                        id: "a-low".into(),
                        name: "A Low".into(),
                        medium: s2_spec::MemoryMedium::vram,
                        adapter: "gpu-a".into(),
                        total_mb: 8_192,
                        used_mb: 6_192,
                        available_mb: 2_000,
                    }),
                ],
                "peer-b" => vec![MemoryPool::from_atom(RawMemoryPoolAtom {
                    id: "b-tie".into(),
                    name: "B Tie".into(),
                    medium: s2_spec::MemoryMedium::vram,
                    adapter: "gpu-b".into(),
                    total_mb: 16_384,
                    used_mb: 4_384,
                    available_mb: 12_000,
                })],
                "peer-c" => vec![MemoryPool::from_atom(RawMemoryPoolAtom {
                    id: "c-top".into(),
                    name: "C Top".into(),
                    medium: s2_spec::MemoryMedium::vram,
                    adapter: "gpu-c".into(),
                    total_mb: 24_576,
                    used_mb: 4_576,
                    available_mb: 20_000,
                })],
                _ => Vec::new(),
            };
            finish_wire_query(
                ResourcePath::COMPUTE_MEMORY_INVENTORY,
                Archetype::pool_and_claims,
                &pools,
                req.wire_query.clone(),
                req.details,
            )
            .map_err(|e| (classify_s2_error_for_fleet(&e), e.to_string()))
        }
    }

    let engine = S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(OrderingFleet));

    // 1. Default PerHost scope: each peer applies `take 1`, no global aggregation
    match engine
        .execute_str("fleet/all system.compute.memory.inventory orderby available_mb desc take 1")
        .unwrap()
    {
        S2Response::FleetResult {
            scope,
            results,
            aggregation,
            ..
        } => {
            assert_eq!(scope, FleetOrderScope::PerHost);
            assert!(aggregation.is_none());
            assert_eq!(results.len(), 3);
            for r in &results {
                if let S2Response::QueryResult { count, .. } = r.response {
                    assert_eq!(count, 1);
                }
            }
        }
        other => panic!("expected FleetResult, got {other:?}"),
    }

    // 2. Global scope with orderby desc + take 2 + select omitting sort field (`available_mb`)
    // Expected global order: `c-top` (20000), then tie between `peer-a` (`a-tie`, 12000) and `peer-b` (`b-tie`, 12000)
    // Deterministic host tie-break MUST place `a-tie` (peer-a) BEFORE `b-tie` (peer-b)!
    match engine
        .execute_str("fleet/all global system.compute.memory.inventory orderby available_mb desc take 2 select id,adapter")
        .unwrap()
    {
        S2Response::FleetResult {
            scope,
            aggregation: Some(agg),
            ..
        } => {
            assert_eq!(scope, FleetOrderScope::Global);
            assert_eq!(agg.scope, FleetOrderScope::Global);
            assert_eq!(agg.total_rows, 4);
            assert_eq!(agg.returned_rows, 2);
            assert_eq!(agg.rows.len(), 2);
            assert_eq!(agg.rows[0]["id"], "c-top");
            assert_eq!(agg.rows[1]["id"], "a-tie");
            // Injected sort field (`available_mb`) MUST be stripped from final projection!
            assert!(agg.rows[0].get("available_mb").is_none());
            assert!(agg.rows[1].get("available_mb").is_none());
        }
        other => panic!("expected global FleetResult with aggregation, got {other:?}"),
    }

    // 3. Global skip + take with orderby
    match engine
        .execute_str("fleet/all global system.compute.memory.inventory orderby available_mb desc skip 1 take 2 select id")
        .unwrap()
    {
        S2Response::FleetResult {
            aggregation: Some(agg),
            ..
        } => {
            assert_eq!(agg.returned_rows, 2);
            assert_eq!(agg.rows[0]["id"], "a-tie");
            assert_eq!(agg.rows[1]["id"], "b-tie");
        }
        other => panic!("expected global skip+take FleetResult, got {other:?}"),
    }

    // 4. Global count & exists
    match engine
        .execute_str("fleet/all global system.compute.memory.inventory count")
        .unwrap()
    {
        S2Response::FleetResult {
            aggregation: Some(agg),
            ..
        } => {
            assert_eq!(agg.count, Some(4));
        }
        other => panic!("expected global count aggregation, got {other:?}"),
    }
    match engine
        .execute_str(
            "fleet/all global system.compute.memory.inventory where available_mb ge 15000 exists",
        )
        .unwrap()
    {
        S2Response::FleetResult {
            aggregation: Some(agg),
            ..
        } => {
            assert_eq!(agg.exists, Some(true));
        }
        other => panic!("expected global exists aggregation, got {other:?}"),
    }
    match engine
        .execute_str(
            "fleet/all global system.compute.memory.inventory where available_mb ge 99999 exists",
        )
        .unwrap()
    {
        S2Response::FleetResult {
            aggregation: Some(agg),
            ..
        } => {
            assert_eq!(agg.exists, Some(false));
        }
        other => panic!("expected global false exists aggregation, got {other:?}"),
    }

    // 5. Unsupported global combinations MUST be rejected explicitly with S2Error::Query
    for unsupported in [
        "fleet/all global system.device.inventory having exports where domain=memory",
        "fleet/all global system.compute.memory.inventory skip 1 take 2",
        "fleet/all global doctor",
    ] {
        let err = engine
            .execute_str(unsupported)
            .expect_err(&format!("`{unsupported}` must be rejected"));
        assert!(
            matches!(err, S2Error::Query { .. }),
            "expected S2Error::Query for `{unsupported}`, got {err:?}"
        );
    }
}

#[cfg(feature = "fleet")]
#[test]
fn s2_05_workload_command_parser_ask_and_local_evaluation() {
    // 1. Local & fleet parsing (both `suitable` and `recommend` aliases)
    let cmd = parse_command_str(
        "fleet/all suitable inference vram=12GiB ram=16GiB max_age=5m split=true allow_unverified=true",
    )
    .unwrap();
    match cmd {
        S2Command::WorkloadRecommend { target_host, spec } => {
            assert_eq!(target_host, "all");
            assert_eq!(spec.profile, WorkloadProfile::Inference);
            assert_eq!(spec.min_vram_mb, Some(12 * 1024));
            assert_eq!(spec.min_ram_mb, Some(16 * 1024));
            assert_eq!(spec.max_evidence_age_secs, 300);
            assert!(spec.allow_multi_gpu_split);
            assert!(!spec.require_verified);
        }
        other => panic!("expected WorkloadRecommend, got {other:?}"),
    }

    let local_cmd =
        parse_command_str("recommend build cores=8 ram=16GiB disk=20GiB max_age=45").unwrap();
    match local_cmd {
        S2Command::WorkloadRecommend { target_host, spec } => {
            assert_eq!(target_host, "this");
            assert_eq!(spec.profile, WorkloadProfile::Build);
            assert_eq!(spec.min_cpu_cores, Some(8));
            assert_eq!(spec.min_ram_mb, Some(16 * 1024));
            assert_eq!(spec.min_disk_mb, Some(20 * 1024));
            assert_eq!(spec.max_evidence_age_secs, 45);
            assert!(spec.require_verified);
        }
        other => panic!("expected WorkloadRecommend, got {other:?}"),
    }

    let peer_cmd = parse_command_str("fleet/peer-a recommend encoding vram=4GiB").unwrap();
    match peer_cmd {
        S2Command::WorkloadRecommend { target_host, spec } => {
            assert_eq!(target_host, "peer-a");
            assert_eq!(spec.profile, WorkloadProfile::Encoding);
            assert_eq!(spec.min_vram_mb, Some(4 * 1024));
        }
        other => panic!("expected WorkloadRecommend, got {other:?}"),
    }

    // Invalid syntax produces clear S2Error::Parse
    for bad in [
        "suitable",
        "suitable bogus",
        "suitable inference vram=abc",
        "suitable inference unknown=1",
        "suitable inference baretoken",
        "fleet/all suitable inference max_age=notaduration",
        "fleet/all suitable inference split=maybe",
        "suitable build duration=0m",
        "suitable build duration=-5h",
        "suitable build duration=8hz",
        "suitable build duration=1h duration=5m",
        "suitable build duration=18446744073709551615d",
    ] {
        let err = parse_command_str(bad).expect_err(&format!("expected parse err for `{bad}`"));
        assert!(
            matches!(err, S2Error::Parse { .. }),
            "expected S2Error::Parse for `{bad}`, got {err:?}"
        );
    }

    for (value, expected) in [
        ("5m", 300),
        ("2h", 7200),
        ("8H", 28800),
        ("1d", 86400),
        ("30", 30),
    ] {
        let S2Command::WorkloadRecommend { spec, .. } = parse_command_str(&format!(
            "fleet/all suitable build duration={value} max_age=15s"
        ))
        .unwrap() else {
            panic!()
        };
        assert_eq!(spec.duration_secs, Some(expected));
        assert_eq!(spec.max_evidence_age_secs, 15);
    }

    // 2. Local standalone evaluation (`target="this"`) does not require Koi
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    let mut spec = WorkloadSpec::for_profile(WorkloadProfile::Inference);
    spec.min_vram_mb = Some(8 * 1024);
    spec.min_ram_mb = Some(8 * 1024);
    let report = engine
        .recommend_workload_at("this", spec, 1_750_000_000_000)
        .unwrap();
    assert!(report.read_only);
    assert_eq!(report.target, "this");
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.observed_at_ms, 1_750_000_000_000);
    // FixtureAdapter has 24 GiB RTX 4090 (18 GiB free) + 64 GiB DRAM (~40 GiB free)
    assert!(report.recommended_host.is_some());
    assert_eq!(report.candidates[0].decision, WorkloadDecision::Recommend);

    // 3. `ask()` resolves workload queries cleanly without regressing `gpu vram`
    let ask_workload = engine.ask("which machine is suitable for inference workload");
    assert!(
        ask_workload.matches[0].cli.contains("suitable inference"),
        "expected workload recommendation #1, got: {:?}",
        ask_workload.matches
    );
    let ask_vram = engine.ask("gpu vram");
    assert_eq!(
        ask_vram.matches[0].cli,
        "s2 system.compute.memory.inventory where medium=vram"
    );
}

#[cfg(feature = "media")]
#[tokio::test]
async fn console_reads_vts_formats_reconciliation_and_watch_stream() {
    use futures_util::StreamExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));

    // 1. Bare moniker `console`, `tty`, and slash-keyed `console/tty1` / `console/tty2`
    for cmd in ["console.screen", "console.screen", "console/tty1.screen"] {
        match engine.execute_str(cmd).unwrap() {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.sensitivity, NamespaceSensitivity::Secret);
                match rep.value {
                    NamespaceValue::ConsoleScreen(screen) => {
                        assert_eq!(screen.id, "tty1");
                        assert_eq!(screen.cols, 80);
                        assert_eq!(screen.rows, 25);
                        assert!(screen.unicode);
                        assert!(screen.has_color);
                        assert!(screen.plain_text().contains("node-zero login:"));
                        assert!(screen.ansi_text().contains("\x1b["));
                    }
                    other => panic!("expected ConsoleScreen for `{cmd}`, got {other:?}"),
                }
            }
            other => panic!("expected NamespaceRead for `{cmd}`, got {other:?}"),
        }
    }

    match engine.execute_str("console/tty2.screen").unwrap() {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.console/tty2.screen");
            match rep.value {
                NamespaceValue::ConsoleScreen(screen) => {
                    assert_eq!(screen.id, "tty2");
                    assert!(!screen.active);
                }
                other => panic!("expected ConsoleScreen for tty2, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead for tty2, got {other:?}"),
    }

    // 2. LinqR collection query on `console.inventory`
    match engine
        .execute_str("console.inventory where active=true select id,cols,rows,unicode,readable")
        .unwrap()
    {
        S2Response::QueryResult {
            domain,
            count,
            rows,
            ..
        } => {
            assert_eq!(domain, "system.console.inventory");
            assert_eq!(count, 1);
            assert_eq!(rows[0]["id"], "tty1");
            assert_eq!(rows[0]["cols"], 80);
            assert_eq!(rows[0]["rows"], 25);
            assert_eq!(rows[0]["unicode"], true);
            assert_eq!(rows[0]["readable"], true);
        }
        other => panic!("expected QueryResult for console.inventory, got {other:?}"),
    }

    // 3. Format negotiation: `as text/plain`, `as text/x-ansi`, `as image/png`
    match engine.execute_str("console.screen as text/plain").unwrap() {
        S2Response::NamespaceRead(rep) => match rep.value {
            NamespaceValue::Blob {
                mime,
                text,
                raw_bytes,
                ..
            } => {
                assert_eq!(mime, "text/plain; charset=utf-8");
                let body = text.expect("plain text");
                assert!(body.contains("node-zero login:"));
                assert!(!body.contains("\x1b["));
                assert_eq!(raw_bytes, body.as_bytes());
            }
            other => panic!("expected text/plain Blob, got {other:?}"),
        },
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    match engine.execute_str("console.screen as text/x-ansi").unwrap() {
        S2Response::NamespaceRead(rep) => match rep.value {
            NamespaceValue::Blob {
                mime,
                text,
                raw_bytes,
                ..
            } => {
                assert_eq!(mime, "text/x-ansi; charset=utf-8");
                let body = text.expect("ansi text");
                assert!(body.contains("\x1b[92;40m"));
                assert_eq!(raw_bytes, body.as_bytes());
            }
            other => panic!("expected text/x-ansi Blob, got {other:?}"),
        },
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    match engine.execute_str("console.screen as image/png").unwrap() {
        S2Response::NamespaceRead(rep) => match rep.value {
            NamespaceValue::Blob {
                mime,
                preview,
                raw_bytes,
                ..
            } => {
                assert_eq!(mime, "image/png");
                assert!(preview.contains("console tty1"));
                assert!(
                    raw_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
                    "expected valid PNG magic header"
                );
            }
            other => panic!("expected image/png Blob, got {other:?}"),
        },
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    // 4. `reconcile_namespace_descriptors` links `priv-tty-console` setup item to `system.console`
    let setup_item = s2_spec::SetupCheckItem {
        id: "priv-tty-console".into(),
        category: SetupCategory::privileges,
        title: "TTY virtual console read access (/dev/vcsa*)".into(),
        status: s2_spec::SetupItemStatus::action_needed,
        auto_applicable: true,
        requires_elevation: true,
        elevation_tool: "sudo".into(),
        detected_detail: "caller not in tty group".into(),
        impact_without: "cannot read /dev/vcsa*".into(),
        unlocks: "system.console".into(),
        native_commands: vec!["sudo usermod -aG tty user".into()],
        config_snippet: None,
    };
    let setup_report = SetupReport::from_items(
        "linux-box".into(),
        "linux".into(),
        "Linux".into(),
        "systemd".into(),
        "linux/procfs".into(),
        "alice".into(),
        false,
        vec![setup_item],
    );
    let reconciled = reconcile_namespace_descriptors(
        s2_spec::console_descriptors("linux/vcsa+vcsu", true, None, None),
        &CapabilityPolicy::default(),
        Some(&setup_report),
        TrustRing::Local,
        false,
    );
    let console_desc = reconciled
        .iter()
        .find(|d| d.namespace == "system.console.screen")
        .expect("system.console.screen descriptor");
    assert_eq!(
        console_desc.availability.setup_item_id.as_deref(),
        Some("priv-tty-console")
    );

    // 5. `ask` resolves virtual console intent
    let ask_console = engine.ask("linux tty console text screen");
    assert!(
        ask_console
            .matches
            .iter()
            .any(|m| m.cli == "s2 console.screen"),
        "expected s2 console in ask matches: {:?}",
        ask_console.matches
    );

    // 6. `watch_console_stream`: initial full frame + zero duplicate frames on idle console
    let cmd = parse_command_str("watch console.screen every 100ms within 320ms").unwrap();
    let spec = match cmd {
        S2Command::Watch(s) => s,
        other => panic!("expected Watch command, got {other:?}"),
    };
    assert_eq!(
        spec.console.as_ref().map(|c| c.policy_namespace()),
        Some("system.console.screen".to_owned())
    );
    let diffs: Vec<_> = watch_console_stream(Arc::clone(&engine), spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        diffs.len(),
        1,
        "idle console must emit exactly 1 initial full frame and 0 duplicates"
    );
    assert!(diffs[0].full);
    assert_eq!(diffs[0].seq, 1);
    assert_eq!(diffs[0].id, "tty1");

    // 7. Stateful mutating console emits initial full frame, skips identical tick, then emits incremental diff
    struct ChangingConsoleAdapter {
        polls: AtomicUsize,
    }
    impl HostAdapter for ChangingConsoleAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for ChangingConsoleAdapter {
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for ChangingConsoleAdapter {
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for ChangingConsoleAdapter {
        fn devices(
            &self,
        ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for ChangingConsoleAdapter {
        fn services(&self, pk: Option<&str>) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
            FixtureAdapter.services(pk)
        }

        fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for ChangingConsoleAdapter {
        fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for ChangingConsoleAdapter {}

    impl PackagesAdapter for ChangingConsoleAdapter {}

    impl DesktopAdapter for ChangingConsoleAdapter {
        fn namespace_console_screen(
            &self,
            _vt_key: Option<&str>,
        ) -> Result<s2_spec::ConsoleScreen, S2Error> {
            let n = self.polls.fetch_add(1, Ordering::SeqCst);
            let line1 = if n < 2 {
                "booting...".to_owned()
            } else {
                "ready!".to_owned()
            };
            Ok(s2_spec::ConsoleScreen {
                id: "tty1".into(),
                index: 1,
                active: true,
                cols: 40,
                rows: 2,
                cursor_x: 0,
                cursor_y: 1,
                unicode: true,
                has_color: false,
                lines: vec!["header".into(), line1],
                ansi_lines: Vec::new(),
                observed_at_ms: 1000 + n as u64 * 100,
            })
        }
    }

    impl MetaAdapter for ChangingConsoleAdapter {
        fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for ChangingConsoleAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    let changing_engine = Arc::new(S2Engine::isolated(Arc::new(ChangingConsoleAdapter {
        polls: AtomicUsize::new(0),
    })));
    let mut change_spec = WatchSpec::for_console(ConsoleWatchTarget {
        vt_key: Some("tty1".into()),
    });
    change_spec.interval = Duration::from_millis(100);
    change_spec.take = Some(2);
    change_spec.within = Some(Duration::from_secs(2));
    let changed_diffs: Vec<_> = watch_console_stream(changing_engine, change_spec)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(changed_diffs.len(), 2);
    assert!(changed_diffs[0].full);
    assert_eq!(changed_diffs[0].changed_lines.len(), 2);
    assert!(!changed_diffs[1].full);
    assert_eq!(changed_diffs[1].changed_lines.len(), 1);
    assert_eq!(changed_diffs[1].changed_lines[0].row, 1);
    assert_eq!(changed_diffs[1].changed_lines[0].text, "ready!");
}

#[test]
fn hostname_preview_obeys_read_policy_and_reports_live_blockers() {
    use s2_spec::{NamespaceRule, PolicyPosture};

    let engine = fixture_engine();
    let mesh = engine.for_caller(TrustRing::Mesh, false);
    let preview = |caller: &S2Engine| {
        let S2Response::NamespaceReceipt(r) =
            caller.execute_str("plan set hostname new-node").unwrap()
        else {
            panic!("expected hostname preview")
        };
        assert!(r.dry_run);
        assert_eq!(r.outcome, "planned_dry_run");
        r.message
    };
    let apply = "set hostname new-node";
    assert!(preview(&mesh).contains("maximum allowed ring: `local`"));
    assert!(matches!(
        mesh.execute_str(apply),
        Err(S2Error::PolicyDenied(_))
    ));

    let mut policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
    engine.set_policy(policy.clone());
    assert!(!preview(&mesh).contains("blocked"));
    let locked = engine.for_caller(TrustRing::Mesh, true);
    assert!(preview(&locked).contains("read-only"));
    assert!(locked.execute_str(apply).is_err());

    policy.overrides.insert(
        "system.host.name".into(),
        NamespaceRule {
            read: Some(TrustRing::Lan),
            write: Some(TrustRing::Lan),
            ..Default::default()
        },
    );
    engine.set_policy(policy.clone());
    let lan = engine.for_caller(TrustRing::Lan, false);
    assert!(preview(&lan).contains("unverified"));
    assert!(matches!(
        lan.execute_str(apply),
        Err(S2Error::PolicyDenied(_))
    ));

    let rule = policy.overrides.get_mut("system.host.name").unwrap();
    rule.write = Some(TrustRing::Off);
    engine.set_policy(policy.clone());
    assert!(preview(&mesh).contains("disabled"));
    assert!(matches!(
        mesh.execute_str(apply),
        Err(S2Error::PolicyDenied(_))
    ));

    policy.overrides.get_mut("system.host.name").unwrap().read = Some(TrustRing::Local);
    engine.set_policy(policy);
    assert!(matches!(
        mesh.execute_str("plan set hostname new-node"),
        Err(S2Error::PolicyDenied(_))
    ));
}

#[test]
fn system_name_get_set_moniker_noop_validation_and_ask() {
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));

    // 1. Capabilities include `system.host.name` with moniker `hostname` and elevation_required = true
    let caps = engine.adapter.namespace_capabilities();
    let desc = caps
        .iter()
        .find(|d| d.namespace == "system.host.name")
        .expect("system.host.name capability descriptor");
    assert_eq!(desc.monikers, "hostname");
    assert_eq!(desc.access, NamespaceAccess::Rw);
    assert_eq!(desc.sensitivity, NamespaceSensitivity::Privileged);
    assert!(desc.elevation_required);
    assert_eq!(desc.backend, "fixture/hostname");

    // 2. `get system.host.name`, `get hostname`, bare `system.host.name`, bare `hostname`
    for cmd in [
        "get system.host.name",
        "get hostname",
        "system.host.name",
        "hostname",
    ] {
        let resp = engine.execute_str(cmd).expect(cmd);
        match resp {
            S2Response::NamespaceRead(rep) => {
                assert_eq!(rep.namespace, "system.host.name");
                assert_eq!(rep.kind, NamespaceKind::Property);
                assert_eq!(rep.access, NamespaceAccess::Rw);
                assert_eq!(rep.sensitivity, NamespaceSensitivity::Privileged);
                assert_eq!(
                    rep.value,
                    NamespaceValue::String {
                        value: "node-zero".into()
                    }
                );
            }
            other => panic!("expected NamespaceRead for `{cmd}`, got {other:?}"),
        }
    }

    // 3. `plan set system.host.name new-node` and moniker `plan set hostname new-node`
    for cmd in [
        "plan set system.host.name new-node",
        "plan set hostname new-node",
    ] {
        let resp = engine.execute_str(cmd).expect(cmd);
        match resp {
            S2Response::NamespaceReceipt(rec) => {
                assert_eq!(rec.namespace, "system.host.name");
                assert_eq!(rec.verb, "set");
                assert!(rec.dry_run);
                assert_eq!(rec.outcome, "planned_dry_run");
                assert!(rec.elevation_required);
                assert_eq!(rec.previous, Some(serde_json::json!("node-zero")));
                assert_eq!(rec.current, Some(serde_json::json!("new-node")));
                assert_eq!(rec.inspect_cmd, Some(format!("s2 get {}", rec.namespace)));
                assert!(rec.native_action.is_some());
                assert!(rec.message.contains("Discovery"));
                assert!(!rec.message.contains("restart"));
                assert!(!rec.message.contains("blocked"));
            }
            other => panic!("expected NamespaceReceipt for `{cmd}`, got {other:?}"),
        }
    }

    // 4. No-op detection when hostname already matches
    let noop_live = engine
        .execute_str("set system.host.name node-zero")
        .expect("no-op live set");
    match noop_live {
        S2Response::NamespaceReceipt(rec) => {
            assert!(!rec.dry_run);
            assert_eq!(rec.outcome, "no_op");
            assert_eq!(rec.previous, Some(serde_json::json!("node-zero")));
            assert_eq!(rec.current, Some(serde_json::json!("node-zero")));
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }
    let noop_dry = engine
        .execute_str("plan set system.host.name node-zero")
        .expect("no-op dry-run");
    match noop_dry {
        S2Response::NamespaceReceipt(rec) => {
            assert!(rec.dry_run);
            assert_eq!(rec.outcome, "planned_dry_run");
        }
        other => panic!("expected NamespaceReceipt, got {other:?}"),
    }

    // 5. Invalid hostnames rejected cleanly (RFC-1123 + shell metacharacters + extra args)
    for bad_cmd in [
        "plan set system.host.name \"bad;rm -rf /\"",
        "plan set system.host.name \"-bad\"",
        "set system.host.name -bad",
        "set system.host.name a.b",
        "plan set system.host.name bad-",
        "plan set system.host.name foo bar",
    ] {
        let err = engine
            .execute_str(bad_cmd)
            .expect_err(&format!("expected invalid hostname `{bad_cmd}` to fail"));
        assert!(
            matches!(err, S2Error::Query { .. } | S2Error::Parse { .. }),
            "unexpected error variant for `{bad_cmd}`: {err:?}"
        );
    }

    // 6. `ask` resolves hostname / rename intents
    for query in [
        "rename host",
        "hostname",
        "system.host.name",
        "change machine name",
    ] {
        let res = engine.ask(query);
        assert!(
            res.matches.iter().any(
                |m| m.cli.contains("system.host.name") || m.intent.contains("system.host.name")
            ),
            "expected system.host.name in ask matches for `{query}`: {:?}",
            res.matches
        );
    }
}

#[test]
fn isolated_engines_share_wake_targets_only_with_their_own_clones() {
    let first = S2Engine::isolated(Arc::new(FixtureAdapter));
    first
        .wol_cache()
        .record_host_nics("peer", None, &first.adapter().wol_nics().unwrap())
        .unwrap();
    assert!(first.clone().wol_cache().lookup_hostname("peer").is_some());
    let second = S2Engine::isolated(Arc::new(FixtureAdapter));
    assert!(second.wol_cache().list().is_empty());
}

#[test]
fn slice1_power_session_substrate_and_wol_end_to_end() {
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    assert!(engine.wol_cache().list().is_empty());
    engine
        .wol_cache()
        .record_host_nics("node-zero", None, &engine.adapter().wol_nics().unwrap())
        .unwrap();

    // 1. Power status, reboot_required, and WoL NICs
    match engine.execute_str("get power").unwrap() {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.power");
            match rep.value {
                NamespaceValue::Subtree { entries } => {
                    assert_eq!(entries["reboot_required"], serde_json::json!(true));
                    assert_eq!(entries["supports_suspend"], serde_json::json!(true));
                    assert!(
                        entries["wol_nics"]
                            .as_array()
                            .is_some_and(|a| !a.is_empty())
                    );
                }
                other => panic!("expected Subtree, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }
    assert!(matches!(
        engine.execute_str("get power.reboot_required").unwrap(),
        S2Response::NamespaceRead(_)
    ));
    assert!(matches!(
        engine
            .execute_str("get power.wake_on_lan.inventory")
            .unwrap(),
        S2Response::QueryResult { .. }
    ));

    // 2. Power dry-run actions (reboot, shutdown, suspend, cancel, wake by cached hostname)
    for cmd in [
        "power plan reboot delay=15s",
        "power plan shutdown delay=5s",
        "power plan suspend",
        "power plan cancel",
        "power plan wake node-zero",
        "power plan wake aa:bb:cc:dd:ee:01",
    ] {
        match engine.execute_str(cmd).expect(cmd) {
            S2Response::NamespaceReceipt(rec) => {
                assert!(rec.dry_run, "{cmd}");
                assert_eq!(rec.outcome, "planned_dry_run", "{cmd}");
            }
            other => panic!("expected NamespaceReceipt for `{cmd}`, got {other:?}"),
        }
    }

    // 3. Session uptime & session.lock
    match engine.execute_str("get session.uptime").unwrap() {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.session.uptime");
            assert_eq!(rep.value, NamespaceValue::Integer { value: 3720 });
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }
    assert!(matches!(
        engine.execute_str("session plan lock").unwrap(),
        S2Response::NamespaceReceipt(_)
    ));

    // 4. Substrate metadata, uptime, and restart
    match engine.execute_str("get substrate").unwrap() {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.substrate");
            match rep.value {
                NamespaceValue::Subtree { entries } => {
                    assert_eq!(
                        entries["init_supervisor"],
                        serde_json::json!("fixture-supervisor (s2)")
                    );
                    assert_eq!(entries["restart_supported"], serde_json::json!(true));
                }
                other => panic!("expected Subtree, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }
    assert!(matches!(
        engine.execute_str("substrate plan restart").unwrap(),
        S2Response::NamespaceReceipt(_)
    ));
}

#[cfg(feature = "fleet")]
#[test]
fn slice2_fleet_scope_packages_and_system_update_end_to_end() {
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));

    // 1. `fleet/<target>` canonical prefix parses identically to `fleet/<target>`
    assert_eq!(
        parse_command_str("fleet/all update plan install").unwrap(),
        S2Command::FleetExec {
            target_host: "all".into(),
            inner_cmd: "update plan install".into(),
            output_format: None,
        }
    );
    assert_eq!(
        parse_command_str("fleet/office-laptop package.updates").unwrap(),
        S2Command::FleetExec {
            target_host: "office-laptop".into(),
            inner_cmd: "package.updates".into(),
            output_format: None,
        }
    );

    // 2. Full Shell-Native LINQ on `system.package.inventory` and `system.package.updates`
    match engine
        .execute_str("system.package.inventory where name ~ open")
        .unwrap()
    {
        S2Response::QueryResult { rows, .. } => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["name"], "openssl");
            assert_eq!(rows[0]["security"], true);
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }
    match engine
        .execute_str("package.updates where security=true")
        .unwrap()
    {
        S2Response::QueryResult { rows, .. } => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["id"], "apt:openssl");
        }
        other => panic!("expected QueryResult, got {other:?}"),
    }

    // 3. `get package.manager.inventory` & `get update`
    assert!(matches!(
        engine.execute_str("get package.manager.inventory").unwrap(),
        S2Response::QueryResult { .. }
    ));
    match engine.execute_str("get update").unwrap() {
        S2Response::NamespaceRead(rep) => {
            assert_eq!(rep.namespace, "system.update");
            match rep.value {
                NamespaceValue::Subtree { entries } => {
                    assert_eq!(entries["auto_update_enabled"], serde_json::json!(true));
                    assert_eq!(entries["pending_software_count"], serde_json::json!(1));
                    assert_eq!(entries["supports_run"], serde_json::json!(true));
                }
                other => panic!("expected Subtree, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    // 4. Dry-run package & update actions
    for cmd in [
        "package plan refresh",
        "package plan upgrade",
        "package plan install ripgrep",
        "package plan remove ripgrep",
        "update plan check",
        "update plan install scope=software",
    ] {
        match engine.execute_str(cmd).expect(cmd) {
            S2Response::NamespaceReceipt(rec) => {
                assert!(rec.dry_run, "{cmd}");
                assert_eq!(rec.outcome, "planned_dry_run", "{cmd}");
            }
            other => panic!("expected NamespaceReceipt for `{cmd}`, got {other:?}"),
        }
    }

    // 5. `watch update` parses cleanly as a WatchRequired(NamespaceWatchTarget)
    match parse_command_str("watch update").unwrap() {
        S2Command::Watch(spec) => {
            assert_eq!(
                spec.namespace.as_ref().map(|n| n.canonical.as_str()),
                Some("system.update")
            );
        }
        other => panic!("expected Watch, got {other:?}"),
    }

    // 6. UpdateJobManager single-flight execution & log tailing
    let mgr = UpdateJobManager::new();
    let started = mgr
        .start_job(s2_spec::UpdateScope::All, "Starting test update", |h| {
            h.set_phase("applying", "Upgrading 1 package", Some(50));
            h.push_log("upgraded openssl 3.0.13 -> 3.0.14");
            h.finish_ok("Completed cleanly", false);
        })
        .expect("should start job");
    assert!(started.job_id.starts_with("upd-"));
    for _ in 0..40 {
        if !mgr.is_running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let final_snap = mgr.snapshot().expect("snapshot present");
    assert_eq!(final_snap.state, "completed");
    assert_eq!(final_snap.progress_pct, Some(100));
    assert_eq!(final_snap.log_tail.len(), 1);

    // 7. JSON round-trip of S2Response::NamespaceRead & DescribeNamespace must NEVER emit duplicate `kind`!
    for cmd in [
        "get power",
        "get update",
        "get session.uptime",
        "describe power",
    ] {
        let resp = engine.execute_str(cmd).expect(cmd);
        let json = serde_json::to_string(&resp).expect("serialize S2Response");
        let parsed: S2Response = serde_json::from_str(&json).unwrap_or_else(|e| {
            panic!("S2Response JSON round-trip failed for `{cmd}`: {e}\njson={json}")
        });
        assert_eq!(parsed, resp, "round-trip mismatch for `{cmd}`");
    }
}

#[test]
fn root_and_point_lookups_are_independent_of_inventory_pagination() {
    use s2_spec::MachineCard;
    use std::sync::Arc;
    struct Many;
    impl FleetProvider for Many {
        fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
            let demo = FixtureFleetProvider::sample_cards().remove(0);
            Ok((1..=1001)
                .map(|i| MachineCard {
                    id: format!("host-{i:04}"),
                    ..demo.clone()
                })
                .collect())
        }
        fn remote_exec(&self, _: &MachineCard, _: &str) -> Result<S2Response, S2Error> {
            unreachable!()
        }
    }

    let eng = S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(Many));

    let root = eng.execute_str("peer").unwrap();
    let entries = &serde_json::to_value(root).unwrap()["value"]["entries"].clone();
    assert_eq!(entries["count"], 1001);
    assert_eq!(entries["complete"], false);
    eng.execute_str("peer/host-1001").unwrap();
    assert!(eng.execute_str("peer/host-1002").is_err());
}

#[test]
fn output_belongs_to_the_fleet_envelope_and_receipts_are_preflighted_in_batches() {
    let command = parse_command_str("fleet/all service.inventory count as ndjson").unwrap();
    assert_eq!(
        command.output_format(),
        Some(S2OutputFormat::Wire(WireFormat::Ndjson))
    );
    for text in [
        "fleet/all service/RpcSs plan restart as protobuf",
        "this then service/RpcSs plan restart as protobuf",
    ] {
        assert!(parse_command_str(text).unwrap().plan().is_err(), "{text}");
    }
}

#[test]
fn direct_card_is_a_document() {
    assert!(matches!(
        fixture_engine().execute_str("card").unwrap(),
        S2Response::Card(_)
    ));
}

#[cfg(feature = "fleet")]
#[test]
fn global_card_demands_rows() {
    let eng = S2Engine::isolated_with_fleet(
        std::sync::Arc::new(FixtureAdapter),
        std::sync::Arc::new(FixtureFleetProvider),
    );
    let r = eng
        .execute_fleet_with_scope("all", "host.card", FleetOrderScope::Global)
        .unwrap();
    assert!(
        matches!(r,S2Response::FleetResult{aggregation:Some(a),failures,..} if a.returned_rows>0 && failures.is_empty())
    );
}
