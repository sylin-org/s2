use super::*;
use crate::{FixtureAdapter, RuntimeAdapter, parse_domain_query_str};
use s2_spec::CapabilityPolicy;
use s2_spec::ServiceRecord;

mod window {
    use super::*;
    use linqr::prelude::Timestamp;

    #[test]
    fn sustained_threshold_cancels_when_metric_recovers_before_deadline() {
        let mut tracker = Episodes::new(Duration::from_micros(10), 1, Rule::empty()).unwrap();
        let mut view = KeyedView::new(1);
        let identity = SnapshotIdentity::new(0, 0);
        let mut tick = |us, value: Option<u64>| {
            let rows = value
                .into_iter()
                .map(|v| ("cpu".into(), serde_json::json!({"value":v})))
                .collect();
            sustained_tick(
                &mut tracker,
                &identity,
                &mut view,
                Timestamp::from_micros(us),
                rows,
            )
            .unwrap()
        };
        for (us, value) in [(0, Some(90)), (9, None), (11, Some(90)), (20, Some(92))] {
            assert!(tick(us, value).is_empty());
        }
        assert_eq!(
            tick(21, Some(95)),
            vec![("cpu".into(), serde_json::json!({"value":95}))]
        );
        assert!(tick(30, Some(96)).is_empty());
        let spec = crate::parse_watch_query_str(
            ResourcePath::METRIC_INVENTORY,
            "where current_value > 80 for 10s within 1m",
        )
        .unwrap();
        assert_eq!(
            spec.temporal,
            Some(Temporal::Sustained(Duration::from_secs(10)))
        );
        assert_eq!(spec.within, Some(Duration::from_secs(60)));
    }
}

#[tokio::test]
async fn shared_router_fans_out_single_poll_to_multiple_subscribers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let polls = Arc::new(AtomicUsize::new(0));
    let hub = Samplers::<ServiceRecord>::default();
    let spec = WatchSpec::new(ResourcePath::SERVICE_INVENTORY);
    let attach = || {
        let count = polls.clone();
        subscribe(
            &hub,
            "system.service.inventory",
            &spec,
            Selection::new(&spec.wire_query).unwrap(),
            |weak| {
                sample(
                    weak,
                    Duration::from_secs(3600),
                    move || {
                        count.fetch_add(1, Ordering::SeqCst);
                        FixtureAdapter.services(None)
                    },
                    |s| s.id.clone(),
                    None,
                )
            },
        )
        .unwrap()
    };
    let (mut a, mut b, mut c) = (attach(), attach(), attach());
    let (x, y, z) = tokio::join!(a.next(), b.next(), c.next());
    let first = x.unwrap().unwrap();
    assert_eq!(first.key, y.unwrap().unwrap().key);
    assert_eq!(first.key, z.unwrap().unwrap().key);
    assert_eq!(first.key, attach().next().await.unwrap().unwrap().key);
    assert_eq!(polls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_and_stale_policy_edits_cannot_publish_and_success_closes_quiet_streams() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    let base = engine.policy_revision();
    let old = engine.policy();
    let next = CapabilityPolicy::for_posture(s2_spec::PolicyPosture::LocalOnly);
    let mut spec = WatchSpec::new(ResourcePath::PROCESS_INVENTORY);
    spec.interval = Duration::from_secs(3600);
    let mut quiet = engine.watch(spec.clone());
    quiet.next().await.unwrap().unwrap();
    let mut buffered = engine.watch(spec);
    assert!(
        engine
            .commit_policy(Some(&base), next.clone(), |_| Err("disk full".into()))
            .is_err()
    );
    assert_eq!(engine.policy(), old);
    assert!(!base.has_changed().unwrap());
    engine
        .commit_policy(Some(&base), next.clone(), |_| Ok(()))
        .unwrap();
    assert!(
        engine
            .commit_policy(Some(&base), old, |_| panic!("stale write"))
            .is_err()
    );
    assert_eq!(engine.policy(), next);
    for stream in [&mut quiet, &mut buffered] {
        let first = tokio::time::timeout(Duration::from_secs(1), stream.next())
            .await
            .unwrap()
            .unwrap();
        assert!(first.is_err());
        assert!(stream.next().await.is_none());
    }
}

#[tokio::test]
async fn dropping_last_subscriber_stops_backing_sampler() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    let mut spec = WatchSpec::new(ResourcePath::PROCESS_INVENTORY);
    spec.interval = Duration::from_secs(3600);
    let mut a = engine.watch(spec.clone());
    let b = engine.watch(spec);
    a.next().await.unwrap().unwrap();
    let group = engine
        .watch_hubs
        .processes
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .upgrade()
        .unwrap();
    let task = group.lock().unwrap().task.clone().unwrap();
    drop(a);
    assert_eq!(group.lock().unwrap().clients.len(), 1);
    assert!(!task.is_finished());
    drop(b);
    assert!(group.lock().unwrap().clients.is_empty());
    tokio::task::yield_now().await;
    assert!(task.is_finished());
    // Retain the old Arc so a stale registry entry can still upgrade.
    let mut again = WatchSpec::new(ResourcePath::PROCESS_INVENTORY);
    again.interval = Duration::from_secs(3600);
    let mut reopened = engine.watch(again);
    tokio::time::timeout(Duration::from_secs(2), reopened.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(group.lock().unwrap().clients.is_empty());
}

#[tokio::test]
async fn editing_unselected_or_veiled_field_is_silent_for_subscriber() {
    let hub = Samplers::<ServiceRecord>::default();
    let mut spec = WatchSpec::new(ResourcePath::SERVICE_INVENTORY);
    spec.no_initial = true;
    spec.wire_query.select = Some(vec!["account".into(), "display_name".into()]);
    let policy = CapabilityPolicy::for_posture(s2_spec::PolicyPosture::OpenLanRead);
    let selection = Selection::with_permit(
        &spec.wire_query,
        permit_for_ring(spec.domain, TrustRing::Lan, &policy),
    )
    .unwrap();
    let mut sub = subscribe(&hub, "system.service.inventory", &spec, selection, |_| {
        std::future::pending()
    })
    .unwrap();
    let group = hub
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .upgrade()
        .unwrap();
    let first = FixtureAdapter.services(None).unwrap().remove(0);
    let mut second = first.clone();
    second.account = "private-change".into();
    second.working_set_mb += 1;
    let mut third = second.clone();
    third.display_name.push_str("-changed");
    {
        let mut g = group.lock().unwrap();
        g.baseline(vec![first.clone()]).unwrap();
        g.route(1, Some(&first), Some(&second)).unwrap();
        assert!(g.clients.values().all(|c| c.batch.is_empty()));
        g.route(2, Some(&second), Some(&third)).unwrap();
        g.flush();
    }
    let item = sub.next().await.unwrap().unwrap();
    assert_eq!(item.seq, 1);
    assert_eq!(item.changed_fields, ["display_name"]);
    assert!(!item.row.to_string().contains("private-change"));
}

#[test]
fn ordered_inventory_preserves_hidden_keys_and_rejects_partial_snapshots() {
    let mut query = parse_domain_query_str(
        ResourcePath::SERVICE_INVENTORY,
        "orderby working_set_mb desc select status",
    )
    .unwrap()
    .wire_query;
    let permit = || {
        permit_for_ring(
            ResourcePath::SERVICE_INVENTORY,
            TrustRing::Local,
            &CapabilityPolicy::default(),
        )
    };
    let read = inventory_reader(permit(), &query, || FixtureAdapter.services(None)).unwrap();
    let rows = read().unwrap();
    assert!(rows.iter().all(|(_, row)| row.get("id").is_none()));
    assert!(rows.iter().any(|(id, _)| id == "EventLog"));
    let mut expected = FixtureAdapter.services(None).unwrap();
    expected.sort_by_key(|r| std::cmp::Reverse(r.working_set_mb));
    assert_eq!(
        rows.iter().map(|r| &r.0).collect::<Vec<_>>(),
        expected.iter().map(|r| &r.id).collect::<Vec<_>>()
    );

    let overflow = inventory_reader(permit(), &query, || {
        let service = FixtureAdapter.services(None)?.remove(0);
        Ok(vec![service; MAX_WATCH_ROWS + 1])
    })
    .unwrap();
    assert!(matches!(
        overflow(),
        Err(S2Error::Query { message, .. }) if message.contains("row limit")
    ));

    query.take = Some(1);
    assert!(inventory_reader::<ServiceRecord>(permit(), &query, || unreachable!()).is_err());
}

#[tokio::test]
async fn typed_tier0_namespace_watch_uses_shared_router_and_ring_permit() {
    use s2_spec::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counter(AtomicUsize);
    use crate::adapter::{
        ComputeAdapter, DesktopAdapter, DeviceAdapter, HostAdapter, MetaAdapter, NetworkAdapter,
        PackagesAdapter, PowerAdapter, RuntimeAdapter, StorageAdapter,
    };
    impl HostAdapter for Counter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<crate::adapter::HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for Counter {
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for Counter {
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for Counter {
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for Counter {
        fn services(&self, key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            FixtureAdapter.services(key)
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

    impl NetworkAdapter for Counter {
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for Counter {
        fn power_status(&self) -> Result<s2_spec::PowerStatus, S2Error> {
            FixtureAdapter.power_status()
        }
        fn power_telemetry(&self) -> Result<Vec<PowerTelemetry>, S2Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            FixtureAdapter.power_telemetry()
        }
    }

    impl PackagesAdapter for Counter {}

    impl DesktopAdapter for Counter {}

    impl MetaAdapter for Counter {
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for Counter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }
    let adapter = Arc::new(Counter(AtomicUsize::new(0)));
    let engine = Arc::new(S2Engine::isolated(adapter.clone()));
    let S2Command::Watch(mut spec) =
        crate::parse_command_str("watch system.power select source every 60s").unwrap()
    else {
        panic!()
    };
    let mut denied = inventory_stream(engine.clone(), spec.clone(), TrustRing::Off, true);
    assert!(matches!(
        denied.next().await,
        Some(Err(S2Error::PolicyDenied(_)))
    ));
    assert_eq!(adapter.0.load(Ordering::SeqCst), 0);
    let mut a = engine.watch(spec.clone());
    spec.wire_query.select = Some(vec!["backend".into()]);
    let mut b = engine.watch(spec);
    assert_eq!(
        a.next().await.unwrap().unwrap().row,
        serde_json::json!({"source":"external"})
    );
    assert_eq!(
        b.next().await.unwrap().unwrap().row,
        serde_json::json!({"backend":"fixture"})
    );
    assert_eq!(adapter.0.load(Ordering::SeqCst), 1);
    let group = engine
        .watch_hubs
        .telemetry
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .upgrade()
        .unwrap();
    assert_eq!(group.lock().unwrap().clients.len(), 2);
    drop((a, b));
    assert!(group.lock().unwrap().task.is_none());
}

#[tokio::test]
async fn typed_namespace_inventory_commands_compile_before_sampling() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    for name in [
        "system.package.inventory",
        "system.package.updates",
        "system.package.suggestion.inventory",
        "system.power",
        "system.thermal.readings",
        "system.power.battery.inventory",
        "system.power.coverage",
        "system.power.inhibitors",
        "system.power.readiness",
        "system.power.history",
        "system.diagnostics",
        "system.session.inventory",
        "system.package.manager.inventory",
        "system.power.wake_on_lan.inventory",
        "system.power.wake_on_lan.cache",
    ] {
        let cmd = crate::parse_command_str(&format!("watch {name} take 1"))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let S2Command::Watch(spec) = cmd else {
            panic!("{name}")
        };
        let plan = prepare_inventory(engine.clone(), &spec, TrustRing::Local, false)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(matches!(plan, Prepared::Shared(_)), "{name}");
    }
}

#[cfg(feature = "media")]
#[tokio::test]
async fn frame_select_merges_only_requested_payloads() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    for (command, fields) in [
        (
            "watch audio.playback.spectrum select peak,bands take 1 within 5s",
            ["bands", "peak"],
        ),
        (
            "watch display.preview select width,height take 1 within 5s",
            ["height", "width"],
        ),
    ] {
        let S2Command::Watch(spec) = crate::parse_command_str(command).unwrap() else {
            panic!()
        };
        let row = engine.watch(spec).next().await.unwrap().unwrap().row;
        let mut names = row
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, fields);
    }
}

#[test]
fn authorized_keyed_snapshot_and_rule_agree() {
    use linqr_wire::Questions;
    let row = FixtureAdapter.services(Some("Spooler")).unwrap().remove(0);
    let permit = s2_spec::permits::permit_for_authorized_source::<ServiceRecord>(TrustRing::Local);
    let query = crate::parse_command_str("service.inventory where id=Spooler").unwrap();
    let crate::S2Command::Query(q) = query else {
        panic!()
    };
    let rule: linqr_wire::AuthorizedRule<ServiceRecord> = permit.compile(&q.wire_query).unwrap();
    assert!(rule.matches(&row).unwrap());
    let selection: KeyedSelection<ServiceRecord> = permit
        .answers(AllOrError { max_rows: 1 })
        .with_key_columns(&["id"])
        .compile(&q.wire_query)
        .unwrap();
    assert!(selection.present(&row).unwrap().is_some());
}
