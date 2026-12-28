use super::*;

/// Deterministic test adapter that can simulate empty clean domains, real findings,
/// and per-domain acquisition failures (e.g. permission denied on `services`).
struct CoverageFixtureAdapter {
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
        Ok(Vec::new())
    }
}

impl StorageAdapter for CoverageFixtureAdapter {
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        Ok(Vec::new())
    }
}

impl DeviceAdapter for CoverageFixtureAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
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
        if let Some(ref reason) = self.fail_services {
            return Err(S2Error::Adapter(reason.clone()));
        }
        Ok(Vec::new())
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Ok(Vec::new())
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Ok(Vec::new())
    }

    fn service_verb(
        &self,
        id: &str,
        _verb: ServiceVerb,
        _dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        Err(S2Error::NotFound {
            domain: "services".into(),
            id: id.into(),
        })
    }
}

impl NetworkAdapter for CoverageFixtureAdapter {
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Ok(Vec::new())
    }
}

impl PowerAdapter for CoverageFixtureAdapter {}

impl PackagesAdapter for CoverageFixtureAdapter {}

impl DesktopAdapter for CoverageFixtureAdapter {}

impl MetaAdapter for CoverageFixtureAdapter {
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
