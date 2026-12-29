use super::*;

/// Deterministic test adapter that can simulate empty clean domains, real findings,
/// and per-domain acquisition failures (e.g. permission denied on `services`).
#[derive(Default)]
struct CoverageFixtureAdapter {
    calls: std::sync::Mutex<Vec<&'static str>>,
    updates: std::sync::Mutex<std::collections::VecDeque<Vec<PackageRecord>>>,
    suggestions: std::sync::Mutex<
        std::collections::VecDeque<Result<Vec<s2_spec::PackageSuggestion>, S2Error>>,
    >,
    installs: std::sync::Mutex<Vec<Vec<String>>>,
    service_rows: std::sync::Mutex<Vec<ServiceRecord>>,
    dispatches: std::sync::Mutex<Vec<String>>,
    fault: Option<&'static str>,
    revoke: std::sync::Mutex<Option<std::sync::Weak<crate::S2Engine>>>,
    lose_audio: bool,
    fail_processes: bool,
    fail_storage: bool,
    read_only_source: Option<&'static str>,
    fail_services: Option<String>,
    include_device_finding: bool,
}

impl HostAdapter for CoverageFixtureAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: "fixture/coverage-test".into(),
            os_family: "linux".into(),
            arch: "x86_64".into(),
            elevation: ElevationLevel::standard,
            caller_user: "test".into(),
            capabilities: vec!["procfs".into(), "systemd".into()],
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        self.calls.lock().unwrap().push("host_facts");
        Ok(HostFacts {
            hostname: "cov-node".into(),
            os_family: "linux".into(),
            os_version: "FixtureOS 1.0".into(),
            kernel_build: "6.18.0".into(),
            arch: "x86_64".into(),
            cpu_brand: "Test CPU".into(),
            physical_cores: 4,
            logical_cpus: 8,
            cpu_usage_ratio: 0.1,
            uptime_secs: 1000,
        })
    }
}

impl ComputeAdapter for CoverageFixtureAdapter {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        self.calls.lock().unwrap().push("memory_pools");
        Ok(Vec::new())
    }
}

impl StorageAdapter for CoverageFixtureAdapter {
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        self.calls.lock().unwrap().push("storage_volumes");
        if self.fail_storage {
            return Err(S2Error::Adapter("volume evidence unavailable".into()));
        }
        Ok(Vec::new())
    }
}

impl DeviceAdapter for CoverageFixtureAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        self.calls.lock().unwrap().push("devices");
        if !self.include_device_finding {
            return Ok((Vec::new(), Vec::new()));
        }
        let bottlenecked = DeviceRecord::from_atom(RawDeviceAtom {
            id: "net-0".into(),
            parent_id: None,
            name: "Test 2.5GbE NIC".into(),
            class: DeviceClass::net,
            vendor: "TestVendor".into(),
            bus_family: BusFamily::pci,
            port_form: PortForm::card_edge,
            present_driver: true,
            problem_code: 0,
            speed_mbps: Some(1000),
            max_mbps: Some(2500),
            link_detail: Some("1000 / 2500 Mbps".into()),
            vram_mb: None,
            driver_service: Some("r8169".into()),
            driver_version: None,
            driver_date: None,
            export_target: None,
            native_instance_id: "PCI\\TEST".into(),
        });
        Ok((vec![bottlenecked], Vec::new()))
    }
}

impl RuntimeAdapter for CoverageFixtureAdapter {
    fn services(&self, _point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        self.calls.lock().unwrap().push("services");
        if let Some(ref reason) = self.fail_services {
            return Err(S2Error::Adapter(reason.clone()));
        }
        let mut rows = self.service_rows.lock().unwrap().clone();
        if let Some(id) = _point_key {
            rows.retain(|s| s.id == id);
            if id == "b"
                && let Some(row) = rows.first_mut()
            {
                match self.fault {
                    Some("identity") => row.binary_path.push_str("-new"),
                    Some("predicate") => row.status = ServiceStatus::up,
                    Some("vanish") => rows.clear(),
                    _ => {}
                }
            }
        }
        Ok(rows)
    }
    fn service_operation(
        &self,
        svc: &ServiceRecord,
        verb: ServiceVerb,
    ) -> Result<ServiceOperation, S2Error> {
        FixtureAdapter.service_operation(svc, verb)
    }
    fn dispatch_service(&self, svc: &ServiceRecord, verb: ServiceVerb) -> ServiceDispatch {
        self.dispatches
            .lock()
            .unwrap()
            .push(format!("{} {}", svc.id, verb.as_str()));
        if svc.id == "b" && self.fault == Some("failure") {
            return Err(ServiceFailure::Dispatch("injected failure".into()));
        }
        if let Some(engine) = self.revoke.lock().unwrap().take().and_then(|w| w.upgrade()) {
            let mut p = engine.policy();
            p.overrides
                .entry("system.service/b.start".into())
                .or_default()
                .set_verb(PolicyVerb::Run, Some(TrustRing::Off));
            engine.set_policy(p);
        }
        if verb == ServiceVerb::enable {
            Ok(ServiceObservation::Startup(Some(ServiceStartMode::auto)))
        } else {
            if let Some(row) = self
                .service_rows
                .lock()
                .unwrap()
                .iter_mut()
                .find(|r| r.id == svc.id)
            {
                row.status = ServiceStatus::up;
            }
            Ok(ServiceObservation::State(Some(ServiceStatus::up)))
        }
    }
    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        if self.fault == Some("overlap") {
            return Ok(vec![ServiceDependency {
                id: "dep".into(),
                service_id: "b".into(),
                target_id: "a".into(),
                relation: DependencyRelation::Required,
            }]);
        }
        Ok(Vec::new())
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        self.calls.lock().unwrap().push("processes");
        if self.fail_processes {
            return Err(S2Error::Adapter("process enumeration failed".into()));
        }
        Ok(Vec::new())
    }

    fn session_lock(&self, dry: bool) -> Result<NamespaceReceipt, S2Error> {
        self.calls
            .lock()
            .unwrap()
            .push(if dry { "preview" } else { "lock" });
        FixtureAdapter.session_lock(dry)
    }
}

impl NetworkAdapter for CoverageFixtureAdapter {
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        self.calls.lock().unwrap().push("sockets");
        Ok(Vec::new())
    }
}

impl PowerAdapter for CoverageFixtureAdapter {
    fn power_policy(
        &self,
        request: crate::power_policy::Request,
    ) -> Result<s2_spec::context::power::PowerPolicyReport, S2Error> {
        use crate::power_policy::Request::*;
        let operation = match request {
            Inspect => "inspect",
            Awake(false) => "preview awake",
            Awake(true) => "commit awake",
            Restore(false) => "preview restore",
            Restore(true) => "commit restore",
        };
        self.calls.lock().unwrap().push(operation);
        Ok(s2_spec::context::power::PowerPolicyReport {
            provider: "fixture".into(),
            operation: operation.into(),
            checkpoint: false,
            settings: Default::default(),
            changes: vec![],
            warnings: vec![],
            blockers: vec![],
            evidence: vec![],
        })
    }
}

impl PackagesAdapter for CoverageFixtureAdapter {
    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        self.calls.lock().unwrap().push("inventory");
        Ok(self
            .updates
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected candidate acquisition"))
    }
    fn pinned_update_managers(&self) -> &'static [&'static str] {
        &["apt", "wua"]
    }

    fn plan_selected_updates(
        &self,
        targets: &[UpdateTarget],
    ) -> Result<SelectedPackageUpdatePlan, S2Error> {
        self.calls.lock().unwrap().push("plan");
        let mut plan = SelectedPackageUpdatePlan {
            targets: targets.to_vec(),
            proof: targets
                .iter()
                .map(|t| format!("{}@{}", t.name, t.candidate_version))
                .collect(),
            dependencies: vec!["child@3".into()],
            blocked: vec![],
            reboot_required: None,
        };
        match self.fault {
            Some("held") => plan.blocked.push(format!("{} held", targets[0].name)),
            Some("widen") => plan.targets.push(targets[0].clone()),
            _ => {}
        }
        Ok(plan)
    }
    fn install_selected_updates(
        &self,
        plan: &SelectedPackageUpdatePlan,
    ) -> Result<UpdateReadback, S2Error> {
        self.calls.lock().unwrap().push("install");
        let mut versions = plan
            .targets
            .iter()
            .map(|t| Some(t.candidate_version.clone()))
            .collect::<Vec<_>>();
        if self.fault == Some("readback") {
            versions[0] = Some("old".into());
        }
        Ok(UpdateReadback {
            versions,
            reboot_required: Some(false),
        })
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        self.suggestions
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected inventory read")
    }
    fn package_action(
        &self,
        action: &str,
        args: &[String],
        dry: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        if action == "install" && !dry {
            self.installs.lock().unwrap().push(args.to_vec());
        }
        self.calls.lock().unwrap().push(match action {
            "refresh" => "refresh",
            "upgrade" => "upgrade",
            _ => "other",
        });
        if action == "upgrade" {
            return Err(S2Error::Adapter("injected upgrade failure".into()));
        }
        FixtureAdapter.package_action(action, args, dry)
    }
}

impl DesktopAdapter for CoverageFixtureAdapter {
    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        let mut calls = self.calls.lock().unwrap();
        let changed = calls.contains(&"endpoints");
        calls.push("endpoints");
        let mut devices = FixtureAdapter.namespace_audio_devices()?;
        if changed {
            if self.lose_audio {
                devices.remove(0);
            } else {
                devices[0].native_id = "replacement".into();
            }
        }
        Ok(devices)
    }

    fn namespace_set(
        &self,
        _: &NamespacePath,
        _: &[String],
        _: Option<(&str, &[u8])>,
        _: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        panic!("a changed endpoint must never reach dispatch")
    }
}

#[test]
fn audio_dispatch_requires_the_same_native_device() {
    for lose_audio in [true, false] {
        let adapter = Arc::new(CoverageFixtureAdapter {
            lose_audio,
            ..Default::default()
        });
        let engine = crate::S2Engine::isolated(adapter.clone());
        let err = engine
            .execute_str("set audio.playback.volume 20%")
            .unwrap_err();
        assert!(err.to_string().contains("Audio endpoint changed"), "{err}");
        assert_eq!(
            adapter
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| **c == "endpoints")
                .count(),
            2
        );
    }
}

impl MetaAdapter for CoverageFixtureAdapter {
    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        self.calls.lock().unwrap().push("capabilities");
        if let Some(source) = self.read_only_source {
            let mut d = s2_spec::context::meta::resource_descriptor(source, "fixture/clipboard");
            d.access = NamespaceAccess::Ro;
            return vec![d];
        }
        FixtureAdapter.namespace_capabilities()
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Ok(Vec::new())
    }
}

#[cfg(feature = "media")]
impl crate::adapter::MediaAdapter for CoverageFixtureAdapter {
    fn media_host(&self) -> String {
        self.info().adapter_id
    }
}

fn sample_finding() -> AnomalyFinding {
    AnomalyFinding {
        code: "DEVICE_LINK_FULL_SPEED".into(),
        severity: AnomalySeverity::warning,
        domain: "devices".into(),
        entity_id: "net-0".into(),
        summary: "Device `net-0` negotiated 1000 Mbps below rated 2500 Mbps".into(),
        inspect_cmd: "s2 system.device.inventory where bus.bottlenecked".into(),
    }
}

#[test]
fn truth_matrix_pure_aggregation_distinguishes_all_four_outcomes() {
    let t_fresh = 1_700_000_050_000_u64;
    let t_stale = 1_699_999_000_000_u64;

    // Row 1: All required checks completed + None -> Healthy (Ok)
    let row1 = aggregate_doctor_report(
        "cov-node",
        vec![
            DomainAuditResult::available("memory", "linqr/rules", 0, t_fresh, Some(1), vec![]),
            DomainAuditResult::available("storage", "linqr/rules", 0, t_fresh, Some(1), vec![]),
            DomainAuditResult::available("devices", "linqr/rules", 0, t_fresh, Some(1), vec![]),
            DomainAuditResult::available("sockets", "linqr/rules", 0, t_fresh, Some(1), vec![]),
            DomainAuditResult::available("services", "linqr/rules", 0, t_fresh, Some(1), vec![]),
        ],
    );
    assert_eq!(row1.health, CardHealth::Ok);
    assert!(row1.is_healthy());
    assert_eq!(row1.coverage.state, CoverageState::Available);
    assert_eq!(row1.coverage.completed_domains, 5);
    assert_eq!(row1.coverage.degraded_domains, 0);
    assert_eq!(row1.total_checks_evaluated, 0);

    // Row 2: All required checks completed + Present -> Attention with evidence
    let row2 = aggregate_doctor_report(
        "cov-node",
        vec![
            DomainAuditResult::available("memory", "linqr/rules", 2, t_fresh, Some(2), vec![]),
            DomainAuditResult::available("storage", "linqr/rules", 1, t_fresh, Some(2), vec![]),
            DomainAuditResult::available(
                "devices",
                "linqr/rules",
                1,
                t_fresh,
                Some(2),
                vec![sample_finding()],
            ),
            DomainAuditResult::available("sockets", "linqr/rules", 3, t_fresh, Some(2), vec![]),
            DomainAuditResult::available("services", "linqr/rules", 5, t_fresh, Some(2), vec![]),
        ],
    );
    assert_eq!(row2.health, CardHealth::Attention);
    assert!(!row2.is_healthy());
    assert_eq!(row2.coverage.state, CoverageState::Available);
    assert_eq!(row2.total_checks_evaluated, 12);
    assert_eq!(row2.anomaly_count, 1);

    // Row 3a: Required rule evaluation failure alongside 4 empty domains -> Indeterminate (NEVER Ok!)
    let row3_err = aggregate_doctor_report(
        "cov-node",
        vec![
            DomainAuditResult::available("memory", "linqr/rules", 0, t_fresh, Some(3), vec![]),
            DomainAuditResult::available("storage", "linqr/rules", 0, t_fresh, Some(3), vec![]),
            DomainAuditResult::available("devices", "linqr/rules", 0, t_fresh, Some(3), vec![]),
            DomainAuditResult::available("sockets", "linqr/rules", 0, t_fresh, Some(3), vec![]),
            DomainAuditResult::unavailable(
                "services",
                "linqr/rules",
                t_fresh,
                Some(3),
                "services policy rule evaluation failed: injected error",
            ),
        ],
    );
    assert_eq!(row3_err.health, CardHealth::Indeterminate);
    assert!(!row3_err.is_healthy());
    assert_eq!(row3_err.coverage.state, CoverageState::Partial);
    assert_eq!(row3_err.coverage.completed_domains, 4);
    assert_eq!(row3_err.coverage.degraded_domains, 1);
    assert_eq!(row3_err.anomaly_count, 0);
    let gap = row3_err.coverage.gaps().next().expect("services gap");
    assert_eq!(gap.domain, "services");
    assert_eq!(gap.checks_evaluated, 0);
    assert!(
        gap.reason
            .as_deref()
            .is_some_and(|r| r.contains("injected error"))
    );

    // Row 3b: Expired/stale required check + zero findings -> Indeterminate with freshness floor
    let row3_stale = aggregate_doctor_report(
        "cov-node",
        vec![
            DomainAuditResult::available("memory", "linqr/rules", 2, t_fresh, None, vec![]),
            DomainAuditResult::available("storage", "linqr/rules", 1, t_fresh, None, vec![]),
            DomainAuditResult::stale(
                "devices",
                "linqr/rules",
                1,
                t_stale,
                None,
                "device snapshot expired (>30s)",
                vec![],
            ),
            DomainAuditResult::available("sockets", "linqr/rules", 2, t_fresh, None, vec![]),
            DomainAuditResult::available("services", "linqr/rules", 4, t_fresh, None, vec![]),
        ],
    );
    assert_eq!(row3_stale.health, CardHealth::Indeterminate);
    assert_eq!(row3_stale.coverage.state, CoverageState::Stale);
    assert_eq!(row3_stale.coverage.observed_at_ms, t_stale);
    assert_eq!(row3_stale.total_checks_evaluated, 10);

    // Row 4: Some checks succeeded with a finding + another failed -> Attention WITH findings AND gaps
    let row4 = aggregate_doctor_report(
        "cov-node",
        vec![
            DomainAuditResult::available("memory", "linqr/rules", 2, t_fresh, None, vec![]),
            DomainAuditResult::available("storage", "linqr/rules", 1, t_fresh, None, vec![]),
            DomainAuditResult::available(
                "devices",
                "linqr/rules",
                1,
                t_fresh,
                None,
                vec![sample_finding()],
            ),
            DomainAuditResult::available("sockets", "linqr/rules", 2, t_fresh, None, vec![]),
            DomainAuditResult::unavailable(
                "services",
                "fixture/scm",
                t_fresh,
                None,
                "access denied enumerating SCM",
            ),
        ],
    );
    assert_eq!(row4.health, CardHealth::Attention);
    assert_eq!(row4.coverage.state, CoverageState::Partial);
    assert_eq!(row4.total_checks_evaluated, 6);
    assert_eq!(row4.anomaly_count, 1);
    assert_eq!(row4.findings[0].code, "DEVICE_LINK_FULL_SPEED");
    assert_eq!(row4.coverage.gaps().count(), 1);
}

#[test]
fn single_aggregation_rule_agrees_across_doctor_this_card_and_mdns_txt() {
    // 1. Clean empty host -> Ok / Available across doctor, this, card
    let clean = CoverageFixtureAdapter {
        fail_services: None,
        include_device_finding: false,
        ..Default::default()
    };
    let doc_ok = collect_host_audit(&clean).unwrap().doctor;
    let this_ok = assemble_this_rollup(&clean).unwrap();
    let card_ok = assemble_machine_card(&clean, CardMode::Ro, 7722).unwrap();
    assert_eq!(doc_ok.health, CardHealth::Ok);
    assert_eq!(this_ok.health, CardHealth::Ok);
    assert_eq!(card_ok.health, CardHealth::Ok);
    assert_eq!(card_ok.coverage, CoverageState::Available);

    // 2. Denied `services` with no other findings -> Indeterminate / Partial everywhere
    let denied = CoverageFixtureAdapter {
        fail_services: Some("permission denied reading service table".into()),
        include_device_finding: false,
        ..Default::default()
    };
    let doc_ind = collect_host_audit(&denied).unwrap().doctor;
    let this_ind = assemble_this_rollup(&denied).unwrap();
    let card_ind = assemble_machine_card(&denied, CardMode::Ro, 7722).unwrap();
    assert_eq!(doc_ind.health, CardHealth::Indeterminate);
    assert_eq!(this_ind.health, CardHealth::Indeterminate);
    assert_eq!(card_ind.health, CardHealth::Indeterminate);
    assert_eq!(doc_ind.coverage.state, CoverageState::Partial);
    assert_eq!(this_ind.coverage.state, CoverageState::Partial);
    assert_eq!(card_ind.coverage, CoverageState::Partial);
    assert_eq!(doc_ind.total_checks_evaluated, 0);

    // Verify mDNS TXT round-trip preserves Indeterminate + Partial faithfully.
    let txt = card_ind.to_mdns_txt();
    let roundtrip =
        MachineCard::from_mdns_txt(&card_ind.id, "192.0.2.50", 7722, &txt).expect("roundtrip");
    assert_eq!(roundtrip.health, CardHealth::Indeterminate);
    assert_eq!(roundtrip.coverage, CoverageState::Partial);
    assert_eq!(roundtrip.anomalies, 0);

    // 3. Denied `services` + real device finding -> Attention / Partial everywhere (findings preserved!)
    let partial_with_finding = CoverageFixtureAdapter {
        fail_services: Some("permission denied reading service table".into()),
        include_device_finding: true,
        ..Default::default()
    };
    let doc_att = collect_host_audit(&partial_with_finding).unwrap().doctor;
    let this_att = assemble_this_rollup(&partial_with_finding).unwrap();
    let card_att = assemble_machine_card(&partial_with_finding, CardMode::Ro, 7722).unwrap();
    assert_eq!(doc_att.health, CardHealth::Attention);
    assert_eq!(this_att.health, CardHealth::Attention);
    assert_eq!(card_att.health, CardHealth::Attention);
    assert_eq!(doc_att.coverage.state, CoverageState::Partial);
    assert_eq!(this_att.coverage.state, CoverageState::Partial);
    assert_eq!(card_att.coverage, CoverageState::Partial);
    assert_eq!(doc_att.total_checks_evaluated, 1);
    assert_eq!(doc_att.anomaly_count, 1);
    assert_eq!(this_att.anomaly_count, 1);
    assert_eq!(card_att.anomalies, 1);
}

#[test]
fn infer_init_system_maps_runit_capability() {
    let info = AdapterInfo {
        adapter_id: "linux/procfs+sysfs+runit".to_owned(),
        os_family: "linux".to_owned(),
        arch: "x86_64".to_owned(),
        caller_user: "sam".to_owned(),
        elevation: ElevationLevel::standard,
        capabilities: vec!["procfs".to_owned(), "runit".to_owned()],
    };
    assert_eq!(infer_init_system(&info, "linux"), "runit");
}

#[test]
fn composed_adapter_exposes_lossless_context_views() {
    let system: &dyn SystemAdapter = &FixtureAdapter;
    let compute: &dyn ComputeAdapter = system;
    let storage: &dyn StorageAdapter = system;
    let network: &dyn NetworkAdapter = system;
    let power: &dyn PowerAdapter = system;
    // The fixture only has a CPU sensor. It must not appear as drive or GPU evidence.
    assert_eq!(power.diagnostics().unwrap().len(), 1);
    assert!(compute.gpu_acceleration().unwrap().is_empty());
    assert!(storage.drive_health().unwrap().is_empty());
    assert_eq!(
        network.wol_nics().unwrap(),
        power.power_status().unwrap().wol_nics
    );
    assert!(power.power_readiness().is_ok());
    #[cfg(feature = "media")]
    {
        let media: &dyn MediaAdapter = system;
        assert_eq!(media.media_host(), system.info().adapter_id);
    }
}

#[test]
fn contract_sync_mcp_admits_the_whole_tree_before_effects() {
    let adapter = Arc::new(CoverageFixtureAdapter::default());
    let engine = crate::S2Engine::isolated(adapter.clone());
    let call = |cmd: &str| {
        let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":cmd}}});
        crate::mcp::handle_mcp_jsonrpc(
            &engine,
            crate::mcp::McpSafetyState {
                read_only_clamp: false,
                effective_read_only: false,
            },
            TrustRing::Local,
            &body.to_string(),
        )
        .unwrap()["result"]
            .clone()
    };
    for cmd in [
        "session do lock then watch service.inventory take 1",
        "session do lock then get cpu also watch service.inventory take 1",
    ] {
        let result = call(cmd);
        assert_eq!(result["isError"], true, "{result}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("watch")
        );
        assert!(adapter.calls.lock().unwrap().is_empty());
    }
    let ok = call("session plan lock then session do lock");
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(*adapter.calls.lock().unwrap(), ["preview", "lock"]);
}

#[test]
fn contract_snapshot_rejects_missing_evidence_but_accepts_empty_inventories() {
    let clean = CoverageFixtureAdapter::default();
    assert!(
        capture_host_snapshot(&clean)
            .unwrap()
            .process_names
            .is_empty()
    );
    let lost = CoverageFixtureAdapter {
        fail_processes: true,
        ..Default::default()
    };
    assert!(assemble_this_rollup(&lost).is_err());
    assert!(capture_host_snapshot(&lost).is_err());
    let partial = CoverageFixtureAdapter {
        fail_services: Some("lost".into()),
        ..Default::default()
    };
    assert!(capture_host_snapshot(&partial).is_err());
    assert!(capture_host_snapshot(&clean).is_ok());
}

#[test]
fn contract_narrow_reads_only_acquire_their_source() {
    for (cmd, expected) in [
        ("get cpu.usage", "host_facts"),
        ("get cpu", "host_facts"),
        ("get storage", "storage_volumes"),
    ] {
        let adapter = Arc::new(CoverageFixtureAdapter::default());
        let engine = crate::S2Engine::isolated(adapter.clone());
        engine.execute_str(cmd).unwrap();
        assert_eq!(*adapter.calls.lock().unwrap(), [expected], "{cmd}");
    }
}

#[test]
fn contract_read_only_provider_cannot_gain_write_access() {
    let path = NamespacePath::parse("clipboard.content").unwrap();
    for source in ["system.clipboard", "system.clipboard.content"] {
        let engine = crate::S2Engine::isolated(Arc::new(CoverageFixtureAdapter {
            read_only_source: Some(source),
            ..Default::default()
        }));
        let desc = engine.describe_namespace(&path).unwrap();
        assert!(
            !desc
                .availability
                .supported_verbs
                .contains(&s2_spec::PolicyVerb::Write)
        );
        assert!(
            !desc
                .availability
                .permitted_verbs
                .contains(&s2_spec::PolicyVerb::Write)
        );
        assert_eq!(desc.access, NamespaceAccess::Ro, "{source}");
    }
}

#[cfg(feature = "media")]
#[tokio::test]
async fn contract_display_terminal_error_retires_sender_before_late_join() {
    let hub = crate::DisplayCaptureHub::new();
    let adapter: Arc<dyn crate::MediaAdapter> = Arc::new(CoverageFixtureAdapter::default());
    let subscribe = || {
        hub.subscribe(
            &adapter,
            None,
            Default::default(),
            false,
            Duration::from_millis(32),
        )
        .unwrap()
    };
    let mut held = Vec::new();
    for _ in 0..8 {
        let mut sub = subscribe();
        assert_eq!(sub.shared_subscriber_count(), 1);
        let packet = tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(packet.is_err());
        assert_eq!(hub.active_stream_count(), 0);
        held.push(sub);
    }
    for mut sub in held {
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), sub.rx.recv())
                .await
                .unwrap(),
            Err(broadcast::error::RecvError::Closed)
        ));
    }
}

#[test]
fn contract_execution_rejects_unexpected_arguments() {
    let engine = crate::S2Engine::isolated(Arc::new(FixtureAdapter));
    for command in [
        "session plan lock",
        "substrate plan restart",
        "update plan check",
        "power plan cancel",
    ] {
        engine.execute_str(command).unwrap();
        assert!(
            engine.execute_str(&format!("{command} extra")).is_err(),
            "{command}"
        );
    }
    for args in [
        "security scope=all",
        "scope=security scope=all",
        "reboot=never reboot=if_needed",
    ] {
        assert!(
            engine
                .execute_str(&format!("update plan install {args}"))
                .is_err()
        );
    }
}

#[cfg(feature = "fleet")]
#[test]
fn contract_peer_fixture_uses_the_same_profile_for_wire_and_command() {
    let card = FixtureFleetProvider::sample_cards().remove(0);
    let wire = ResourceWireQuery::new(
        s2_spec::ResourcePath::PROCESS_INVENTORY,
        None,
        Default::default(),
        false,
    );
    let command = FixtureFleetProvider
        .remote_exec(&card, "system.process.inventory")
        .unwrap();
    let structured = FixtureFleetProvider
        .remote_wire_query(&card, &wire)
        .unwrap();
    let rows = |response: S2Response| {
        let S2Response::QueryResult { rows, .. } = response else {
            panic!("expected rows")
        };
        assert!(!rows.is_empty());
        rows
    };
    assert_eq!(rows(command), rows(structured));
    assert!(
        FixtureFleetProvider
            .remote_exec(&card, "session do lock")
            .is_err()
    );
}

#[test]
fn contract_misreported_service_success_is_rejected() {
    let mut receipt =
        invoke_service(&FixtureAdapter, "Spooler", ServiceVerb::restart, false).unwrap();
    receipt.outcome = ReceiptOutcome::converged;
    receipt.converged = false;
    assert!(S2Response::Mutation(receipt).action_failed());
}

#[test]
fn contract_read_only_snapshot_rejection_precedes_acquisition() {
    let spy = Arc::new(CoverageFixtureAdapter::default());
    let engine = crate::S2Engine::isolated(spy.clone()).for_caller(TrustRing::Local, true);
    let path = crate::test_support::unique_path("forbidden-snapshot.json");
    let cmd = crate::S2Command::Snapshot {
        path: Some(path.to_string_lossy().into_owned()),
    };
    assert!(cmd.plan().unwrap().mutates());
    assert!(engine.execute_command(cmd).is_err());
    assert!(spy.calls.lock().unwrap().is_empty());
    assert!(!path.exists());
}

#[test]
fn batch_preflight_rejects_invalid_later_work_without_invocation() {
    let spy = Arc::new(CoverageFixtureAdapter::default());
    let engine = crate::S2Engine::isolated(spy.clone());
    for suffix in [
        "then update do install scope=all scope=security",
        "then update do check typo",
        "then package do upgrade invalid",
        "then power.policy do awake --apply",
        "then package do install",
        "then power do wake demo broadcast=invalid",
        "then power do reboot delay=1 delay=2",
        "then session plan lock --dry-run",
        "then watch service.inventory take 1 then help",
        "also watch service.inventory take 1",
        "then fleet/all watch service.inventory take 1",
    ] {
        assert!(
            engine
                .execute_str(&format!("session do lock {suffix}"))
                .is_err(),
            "{suffix}"
        );
        assert!(spy.calls.lock().unwrap().is_empty(), "{suffix}");
    }
}

#[test]
fn batch_budget_and_index_order_are_stable() {
    let engine = crate::S2Engine::isolated(Arc::new(FixtureAdapter));
    let cmd = (0..24)
        .map(|i| if i % 2 == 0 { "help" } else { "describe" })
        .collect::<Vec<_>>()
        .join(" also ");
    let crate::S2Response::Batch { results, .. } = engine.execute_str(&cmd).unwrap() else {
        panic!()
    };
    assert_eq!(results.len(), 24);
    for (i, result) in results.iter().enumerate() {
        assert_eq!(matches!(result, crate::S2Response::Help(_)), i % 2 == 0);
    }
    let over = crate::S2Command::Batch {
        mode: crate::BatchMode::Sequential,
        clauses: vec![crate::S2Command::Help; 129],
    };
    assert!(engine.execute_command(over).is_err());
}

#[cfg(feature = "media")]
#[test]
fn watch_target_must_be_unambiguous() {
    let engine = crate::S2Engine::isolated(Arc::new(FixtureAdapter));
    let crate::S2Command::Watch(mut spec) =
        crate::parse_command_str("watch display.capture").unwrap()
    else {
        panic!()
    };
    spec.namespace = Some(crate::watch::NamespaceWatchTarget {
        canonical: "system.clipboard".into(),
    });
    assert!(
        engine
            .execute_command(crate::S2Command::Watch(spec))
            .is_err()
    );
}

#[test]
fn admitted_batch_keeps_completed_results_on_runtime_failure() {
    for (join, count) in [("then", 2), ("also", 3)] {
        let spy = Arc::new(CoverageFixtureAdapter::default());
        let engine = crate::S2Engine::isolated(spy.clone());
        let response = engine
            .execute_str(&format!(
                "session do lock {join} diff missing-baseline-for-batch-test.json {join} help"
            ))
            .unwrap();
        assert!(response.action_failed());
        let crate::S2Response::Batch { results, .. } = response else {
            panic!()
        };
        assert_eq!(results.len(), count);
        assert!(matches!(results[0], crate::S2Response::NamespaceReceipt(_)));
        assert!(matches!(
            results[1],
            crate::S2Response::ClauseFailure { index: 1, .. }
        ));
        assert_eq!(*spy.calls.lock().unwrap(), ["lock"]);
    }
}

#[test]
fn standard_metric_sources_distinguish_empty_failed_and_recovered() {
    let mut spy = CoverageFixtureAdapter {
        fail_storage: true,
        ..Default::default()
    };
    assert!(standard_metrics(&spy).is_err());
    assert_eq!(
        *spy.calls.lock().unwrap(),
        ["host_facts", "memory_pools", "storage_volumes"]
    );
    spy.fail_storage = false;
    let rows = standard_metrics(&spy).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "cpu.total");
}

#[cfg(feature = "fleet")]
#[test]
fn wake_cache_learns_only_verified_complete_observations_across_command_and_mcp() {
    let engine = crate::S2Engine::isolated_with_fleet(
        Arc::new(FixtureAdapter),
        Arc::new(FixtureFleetProvider),
    );
    for cmd in [
        "fleet/node-small get power.wake_on_lan.inventory",
        "fleet/workstation-01 power.wake_on_lan.inventory take 1",
        "fleet/workstation-01 power.wake_on_lan.inventory select interface",
    ] {
        engine.execute_str(cmd).unwrap();
        assert!(engine.wol_cache().list().is_empty());
    }
    engine
        .execute_str("fleet/workstation-01 get power.wake_on_lan.inventory")
        .unwrap();
    assert!(
        engine
            .wol_cache()
            .lookup_hostname("workstation-01")
            .is_some()
    );
    let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"fleet/test-01 get power.wake_on_lan.inventory"}}});
    let result = crate::mcp::handle_mcp_jsonrpc(
        &engine,
        crate::mcp::McpSafetyState {
            read_only_clamp: true,
            effective_read_only: true,
        },
        TrustRing::Local,
        &body.to_string(),
    )
    .unwrap();
    assert_ne!(result["result"]["isError"], true, "{result}");
    assert!(engine.wol_cache().lookup_hostname("test-01").is_some());
}

#[test]
fn action_pipeline_authorizes_the_entire_sequence_and_stops_at_first_failure() {
    let adapter = Arc::new(CoverageFixtureAdapter::default());
    let engine = crate::S2Engine::isolated(adapter.clone());
    let pipeline = "package do refresh and upgrade and refresh";
    let mut policy = s2_spec::CapabilityPolicy::default();
    policy
        .overrides
        .entry("system.package.upgrade".into())
        .or_default()
        .set_verb(s2_spec::PolicyVerb::Run, Some(TrustRing::Off));
    engine.set_policy(policy);
    assert!(engine.execute_str(pipeline).is_err());
    assert!(adapter.calls.lock().unwrap().is_empty());
    engine.set_policy(s2_spec::CapabilityPolicy::default());
    let result = engine.execute_str(pipeline).unwrap();
    assert!(result.action_failed());
    let crate::S2Response::Batch { results, .. } = result else {
        panic!()
    };
    assert!(
        matches!(results.as_slice(),[crate::S2Response::NamespaceReceipt(r),crate::S2Response::ClauseFailure{index:1,..}] if !r.dry_run)
    );
    assert_eq!(*adapter.calls.lock().unwrap(), ["refresh", "upgrade"]);
}

#[test]
fn power_policy_routes_preview_and_commit_separately() {
    let spy = Arc::new(CoverageFixtureAdapter::default());
    let engine = crate::S2Engine::isolated(spy.clone());
    for mode in ["plan", "do"] {
        for verb in ["awake", "restore"] {
            let response = engine
                .execute_str(&format!("power.policy {mode} {verb}"))
                .unwrap();
            assert!(!response.action_failed());
            let crate::S2Response::NamespaceReceipt(receipt) = response else {
                panic!()
            };
            assert_eq!(receipt.dry_run, mode == "plan");
            assert_eq!(receipt.namespace, format!("system.power.policy.{verb}"));
        }
    }
    assert_eq!(
        *spy.calls.lock().unwrap(),
        [
            "preview awake",
            "preview restore",
            "commit awake",
            "commit restore"
        ]
    );
}

mod selections;
