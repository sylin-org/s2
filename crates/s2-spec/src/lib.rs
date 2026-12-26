#![forbid(unsafe_code)]

pub mod conditions;
pub mod console;
pub mod domains;
pub mod fleet_query;
pub mod impact;
pub mod namespace;
pub mod manifest;
pub mod observation;
pub mod operator;
pub mod telemetry;
pub use telemetry::{CapabilityGap, HistoricalSignal, ObservationEvidence, PowerCoverage, BatteryReading, ThermalReading, DiagnosticReading, PowerEvent, PowerInhibitor, PowerReadiness, PowerTelemetry};
pub mod packages;
pub mod policy;
pub mod receipt;
pub mod schema;
pub mod setup;
pub mod workload;

pub use conditions::{Condition,ThermalPressure};
pub use console::*;
pub use domains::*;
pub use fleet_query::*;
pub use impact::*;
pub use namespace::*;
pub use observation::*;
pub use operator::*;
pub use packages::*;
pub use policy::*;
pub use receipt::*;
pub use schema::*;
pub use setup::*;
pub use workload::*;

#[cfg(test)]
mod tests {
    use super::*;
    use linqr::prelude::*;

    #[test]
    fn decode_cm_problem_covers_standard_and_fallback_codes() {
        assert_eq!(decode_cm_problem(0), "OK");
        assert_eq!(decode_cm_problem(1), "CM_PROB_NOT_CONFIGURED");
        assert_eq!(
            decode_cm_problem(10),
            "CM_PROB_FAILED_START: This device cannot start"
        );
        assert_eq!(
            decode_cm_problem(12),
            "CM_PROB_NORMAL_CONFLICT: Not enough free resources"
        );
        assert_eq!(
            decode_cm_problem(14),
            "CM_PROB_NEED_RESTART: Restart required"
        );
        assert_eq!(
            decode_cm_problem(18),
            "CM_PROB_REINSTALL: Reinstall drivers"
        );
        assert_eq!(
            decode_cm_problem(22),
            "CM_PROB_DISABLED: Device is disabled"
        );
        assert_eq!(decode_cm_problem(24), "CM_PROB_DEVICE_NOT_THERE");
        assert_eq!(
            decode_cm_problem(28),
            "CM_PROB_FAILED_INSTALL: Drivers not installed"
        );
        assert_eq!(
            decode_cm_problem(31),
            "CM_PROB_FAILED_ADD: Windows cannot load the drivers required for this device"
        );
        assert_eq!(decode_cm_problem(32), "CM_PROB_DISABLED_SERVICE");
        assert_eq!(decode_cm_problem(37), "CM_PROB_FAILED_DRIVER_ENTRY");
        assert_eq!(decode_cm_problem(39), "CM_PROB_DRIVER_FAILED_LOAD");
        assert_eq!(
            decode_cm_problem(43),
            "CM_PROB_FAILED_POST_START: Device reported problems and was stopped"
        );
        assert_eq!(
            decode_cm_problem(45),
            "CM_PROB_PHANTOM: Hardware not currently connected"
        );
        assert_eq!(decode_cm_problem(48), "CM_PROB_DRIVER_BLOCKED");
        assert_eq!(decode_cm_problem(52), "CM_PROB_UNSIGNED_DRIVER");
        assert_eq!(
            decode_cm_problem(999),
            "CM_PROB_UNKNOWN: Device Manager reported a driver/hardware fault"
        );
    }

    #[test]
    fn stage2_device_synthesis_and_policy_audit_work() {
        let healthy_gpu = DeviceRecord::from_atom(RawDeviceAtom {
            id: "gpu-0".into(),
            parent_id: None,
            name: "RTX 4090".into(),
            class: DeviceClass::gpu,
            vendor: "NVIDIA".into(),
            bus_family: BusFamily::pci,
            port_form: PortForm::card_edge,
            present_driver: true,
            problem_code: 0,
            speed_mbps: Some(32_000),
            max_mbps: Some(32_000),
            link_detail: Some("PCIe Gen4 x16".into()),
            vram_mb: Some(24_576),
            driver_service: Some("nvlddmkm".into()),
            driver_version: Some("32.0.15.6636".into()),
            driver_date: Some("2025-12-03".into()),
            export_target: Some("memory/vram-gpu-0".into()),
            native_instance_id: "PCI\\VEN_10DE".into(),
        });
        let bottlenecked_ssd = DeviceRecord::from_atom(RawDeviceAtom {
            id: "usb-ssd-1".into(),
            parent_id: Some("usb-hub-0".into()),
            name: "NVMe USB-C Enclosure".into(),
            class: DeviceClass::storage,
            vendor: "Realtek".into(),
            bus_family: BusFamily::usb,
            port_form: PortForm::type_c,
            present_driver: true,
            problem_code: 0,
            speed_mbps: Some(480),
            max_mbps: Some(10_000),
            link_detail: Some("USB 2.0 (480 / 10000 Mbps)".into()),
            vram_mb: None,
            driver_service: Some("USBSTOR".into()),
            driver_version: Some("10.0.26100.1".into()),
            driver_date: Some("2024-06-21".into()),
            export_target: Some("storage/e".into()),
            native_instance_id: "USB\\VID_0BDA".into(),
        });
        let monitor = DeviceRecord::from_atom(RawDeviceAtom {
            id: "disp-0".into(),
            parent_id: Some("gpu-0".into()),
            name: "Dell U2723QE".into(),
            class: DeviceClass::display,
            vendor: "Dell".into(),
            bus_family: BusFamily::pci,
            port_form: PortForm::unknown,
            present_driver: true,
            problem_code: 0,
            speed_mbps: None,
            max_mbps: None,
            link_detail: None,
            vram_mb: None,
            driver_service: Some("monitor".into()),
            driver_version: None,
            driver_date: None,
            export_target: None,
            native_instance_id: "DISPLAY\\DEL423F".into(),
        });
        let sata_drive = DeviceRecord::from_atom(RawDeviceAtom {
            id: "sata-0".into(),
            parent_id: None,
            name: "Crucial MX500".into(),
            class: DeviceClass::storage,
            vendor: "Crucial".into(),
            bus_family: BusFamily::sata,
            port_form: PortForm::unknown,
            present_driver: true,
            problem_code: 43,
            speed_mbps: None,
            max_mbps: None,
            link_detail: None,
            vram_mb: None,
            driver_service: Some("storahci".into()),
            driver_version: None,
            driver_date: None,
            export_target: None,
            native_instance_id: "SCSI\\DISK&VEN_CT".into(),
        });

        assert_eq!(healthy_gpu.port.connector, ConnectorType::pcie);
        assert_eq!(healthy_gpu.problem_reason, "OK");
        assert!(!healthy_gpu.bus.bottlenecked);
        assert_eq!(bottlenecked_ssd.port.connector, ConnectorType::usb_c);
        assert!(bottlenecked_ssd.bus.bottlenecked);
        assert_eq!(monitor.port.connector, ConnectorType::display_out);
        assert_eq!(sata_drive.port.connector, ConnectorType::sata);
        assert_eq!(sata_drive.binding, BindingState::degraded);
        assert_eq!(
            sata_drive.problem_reason,
            "CM_PROB_FAILED_POST_START: Device reported problems and was stopped"
        );

        let devices = vec![healthy_gpu, bottlenecked_ssd, monitor, sata_drive];
        let hits = (&devices)
            .query(|d| d.port.connector == ConnectorType::usb_c && d.bus.bottlenecked)
            .all()
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "usb-ssd-1");

        let violations = (&devices).audit(&DeviceRecord::policy()).unwrap();
        assert_eq!(violations.len(), 2);

        // Verify genuine RuleSeverity::Must vs RuleSeverity::Warn from #[must] vs #[should]
        let usb_viols = &violations
            .iter()
            .find(|(d, _)| d.id == "usb-ssd-1")
            .expect("usb-ssd-1 violation")
            .1;
        assert_eq!(usb_viols[0].code, "DEVICE_LINK_FULL_SPEED");
        assert_eq!(usb_viols[0].severity, RuleSeverity::Warn);

        let sata_viols = &violations
            .iter()
            .find(|(d, _)| d.id == "sata-0")
            .expect("sata-0 violation")
            .1;
        assert_eq!(sata_viols[0].code, "DEVICE_DRIVER_HEALTHY");
        assert_eq!(sata_viols[0].severity, RuleSeverity::Must);
    }

    #[test]
    fn linqr_multi_severity_policies_and_unprivileged_socket_id() {
        let hot_mem = vec![MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "dram-system".into(),
            name: "DRAM".into(),
            medium: MemoryMedium::dram,
            adapter: "system".into(),
            total_mb: 1000,
            used_mb: 930,
            available_mb: 70,
        })];
        let mem_v = (&hot_mem).audit(&MemoryPool::policy()).unwrap();
        assert_eq!(mem_v.len(), 1);
        assert_eq!(mem_v[0].1[0].code, "MEM_POOL_HEADROOM");
        assert_eq!(mem_v[0].1[0].severity, RuleSeverity::Warn);

        let full_vol = vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "c".into(),
            mount: "C:\\".into(),
            label: "OS".into(),
            filesystem: "NTFS".into(),
            bus: BusFamily::nvme,
            removable: false,
            readonly: false,
            total_mb: 1000,
            available_mb: 50,
        })];
        let vol_v = (&full_vol).audit(&StorageVolume::policy()).unwrap();
        assert_eq!(vol_v.len(), 1);
        assert_eq!(vol_v[0].1[0].code, "STORAGE_VOLUME_HEADROOM");
        assert_eq!(vol_v[0].1[0].severity, RuleSeverity::Warn);

        let sock_unpriv = SocketBinding::from_atom(RawSocketAtom {
            protocol: SocketProto::tcp,
            local_addr: "0.0.0.0".into(),
            port: 5432,
            state: SocketState::listen,
            pid: None,
            process_name: "unprivileged".into(),
        });
        assert_eq!(sock_unpriv.id, "tcp-0.0.0.0:5432-unpriv");
        assert_eq!(sock_unpriv.pid, None);
        let sock_v = (&[sock_unpriv]).audit(&SocketBinding::policy()).unwrap();
        assert_eq!(sock_v.len(), 1);
        assert_eq!(sock_v[0].1[0].code, "SENSITIVE_PORT_EXPOSURE");
        assert_eq!(sock_v[0].1[0].severity, RuleSeverity::Warn);
    }

    fn sample_machine_card() -> MachineCard {
        MachineCard {
            id: "leo-desktop-01".into(),
            address: "192.168.1.10".into(),
            port: 7722,
            os: "windows".into(),
            distro: "Windows 11 Pro".into(),
            arch: "x86_64".into(),
            init: "scm".into(),
            mode: CardMode::Ro,
            cpu_brand: "AMD Ryzen 9 7950X".into(),
            cpu_cores: 16,
            cpu_threads: 32,
            dram_mb: 65_536,
            gpu: "NVIDIA GeForce RTX 4090".into(),
            vram_mb: 24_576,
            storage_gb: 2048,
            storage_buses: vec!["nvme".into(), "sata".into()],
            caps: vec![
                "dxgi_vram".into(),
                "win32_scm".into(),
                "nt_process_info".into(),
            ],
            health: CardHealth::Ok,
            anomalies: 0,
            coverage: CoverageState::Available,
            trust: CardTrust::Ambient,
            https_url: String::new(),
        }
    }

    #[test]
    fn machine_card_caps_array_exact_contains_rejects_partial_substring() {
        let cards = [sample_machine_card()];
        assert_eq!(
            cards
                .query(|c| c.caps.contains("dxgi_vram") && c.caps.len() == 3)
                .count()
                .unwrap(),
            1
        );
        assert_eq!(cards.query(|c| c.caps.contains("vram")).count().unwrap(), 0);
        assert_eq!(
            cards
                .query(|c| c.storage_buses.contains("nvme"))
                .count()
                .unwrap(),
            1
        );
    }

    #[test]
    fn machine_card_json_round_trip() {
        let card = sample_machine_card();
        let mut json = serde_json::to_value(&card).unwrap();
        assert_eq!(json["storage_buses"], "nvme,sata");
        assert_eq!(json["caps"], "dxgi_vram,win32_scm,nt_process_info");
        assert_eq!(
            serde_json::from_value::<MachineCard>(json.clone()).unwrap(),
            card
        );
        json["caps"] = serde_json::json!(card.caps);
        json["storage_buses"] = serde_json::json!(card.storage_buses);
        assert_eq!(serde_json::from_value::<MachineCard>(json).unwrap(), card);
    }

    #[test]
    fn machine_card_mdns_txt_roundtrip_and_snake_case_enums() {
        let card = sample_machine_card();
        let txt = card.to_mdns_txt();
        assert!(
            !txt.iter().any(|(k, _)| k == "trust" || k == "https_url"),
            "trust must never be self-asserted over unauthenticated mDNS TXT"
        );
        let encoded_bytes: usize = txt.iter().map(|(k, v)| 1 + k.len() + 1 + v.len()).sum();
        assert!(
            encoded_bytes <= 400,
            "expected compact single-UDP mDNS TXT <= 400 bytes, got {encoded_bytes}"
        );

        let decoded = MachineCard::from_mdns_txt("leo-desktop-01", "192.168.1.10", 7722, &txt)
            .expect("lossless mDNS decode");
        assert_eq!(decoded, card);

        // Long CPU/GPU strings truncate cleanly to <= 48 chars
        let mut long_card = card.clone();
        long_card.cpu_brand = "Intel(R) Xeon(R) Platinum 8490H Processor With Very Long Marketing Name".into();
        long_card.gpu = "NVIDIA RTX 6000 Ada Generation Workstation Edition With Extra Labels".into();
        let long_txt = long_card.to_mdns_txt();
        let long_decoded =
            MachineCard::from_mdns_txt("leo-desktop-01", "192.168.1.10", 7722, &long_txt)
                .expect("truncated decode");
        assert!(long_decoded.cpu_brand.chars().count() <= 48);
        assert!(long_decoded.gpu.chars().count() <= 48);

        // Malformed TXT without os/arch returns None
        assert!(MachineCard::from_mdns_txt("x", "1.2.3.4", 7722, &[]).is_none());

        // Verify #[linqr(rename_all = "snake_case")] variants on CardMode & CardHealth
        let schema = MachineCard::schema();
        let mode_col = schema.columns.iter().find(|c| c.path == ["mode"]).unwrap();
        assert_eq!(mode_col.variants, Some(&["local", "ro", "rw"][..]));
        let health_col = schema.columns.iter().find(|c| c.path == ["health"]).unwrap();
        assert_eq!(
            health_col.variants,
            Some(&["ok", "attention", "indeterminate"][..])
        );
        let cov_col = schema
            .columns
            .iter()
            .find(|c| c.path == ["coverage"])
            .unwrap();
        assert_eq!(
            cov_col.variants,
            Some(&["available", "partial", "stale", "unavailable"][..])
        );
        let trust_col = schema.columns.iter().find(|c| c.path == ["trust"]).unwrap();
        assert_eq!(trust_col.variants, Some(&["verified", "ambient", "local"][..]));
    }

    #[test]
    fn card_trust_linq_filtering_and_backwards_compat_json() {
        assert_eq!(CardTrust::Verified.as_str(), "verified");
        assert_eq!(CardTrust::Ambient.as_str(), "ambient");
        assert_eq!(CardTrust::Local.as_str(), "local");
        assert_eq!(CardTrust::default(), CardTrust::Ambient);

        // Legacy MachineCard JSON without `trust` or `https_url` deserializes cleanly.
        let legacy_json = serde_json::json!({
            "id": "legacy-node",
            "address": "192.168.1.44",
            "port": 7722,
            "os": "linux",
            "distro": "Debian 13",
            "arch": "x86_64",
            "init": "systemd",
            "mode": "ro",
            "cpu_brand": "Intel N100",
            "cpu_cores": 4,
            "cpu_threads": 4,
            "dram_mb": 16384,
            "gpu": "none",
            "vram_mb": 0,
            "storage_gb": 512,
            "storage_buses": "nvme",
            "caps": "procfs,systemd",
            "health": "ok",
            "anomalies": 0
        });
        let legacy_card: MachineCard = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(legacy_card.trust, CardTrust::Ambient);
        assert!(legacy_card.https_url.is_empty());

        let mut verified_card = legacy_card.clone();
        verified_card.id = "verified-node".into();
        verified_card.trust = CardTrust::Verified;
        verified_card.https_url = "https://s2.verified-node.internal".into();

        // Even if someone encodes a Verified card to mDNS TXT, decoding always yields Ambient.
        let txt = verified_card.to_mdns_txt();
        let decoded = MachineCard::from_mdns_txt("verified-node", "192.168.1.44", 7722, &txt).unwrap();
        assert_eq!(decoded.trust, CardTrust::Ambient);
        assert!(decoded.https_url.is_empty());

        let cards = vec![legacy_card, verified_card];
        let hits = (&cards)
            .query(|c| c.trust == CardTrust::Verified)
            .all()
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "verified-node");

        // ExplainReport & KoiSpaceSummary roundtrip + MutationReceipt backwards compat
        let report = ExplainReport {
            target: "s2".into(),
            koi_connected: true,
            verdict: "Healthy".into(),
            steps: vec![ExplainStep {
                axis: "horizontal".into(),
                layer: "koi.route".into(),
                status: "ok".into(),
                detail: "mapped".into(),
            }],
            inspect_cmds: vec!["s2 doctor".into()],
        };
        let rt: ExplainReport =
            serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        assert_eq!(rt, report);

        let legacy_receipt_json = serde_json::json!({
            "domain": "services",
            "entity_id": "Spooler",
            "verb": "restart",
            "dry_run": true,
            "outcome": "planned_dry_run",
            "converged": false,
            "backend": "fixture",
            "elevation_required": true,
            "pre_status": "up",
            "post_status": "up",
            "expected_status": "up",
            "elapsed_ms": 0,
            "message": "dry-run",
            "native_action": "sc.exe restart Spooler",
            "inspect_native": "sc.exe qc Spooler"
        });
        let receipt: MutationReceipt = serde_json::from_value(legacy_receipt_json).unwrap();
        assert!(receipt.horizontal_routes.is_empty());
        let serialized_receipt = serde_json::to_value(&receipt).unwrap();
        assert!(serialized_receipt.get("horizontal_routes").is_none());
    }

    #[test]
    fn host_diff_detects_clean_and_changed_state() {
        use std::collections::BTreeMap;

        let base = HostSnapshot {
            timestamp_ms: 1_000,
            hostname: "node-zero".into(),
            dram_used_mb: 8_000,
            vram_used_mb: 2_000,
            sockets: vec!["tcp 127.0.0.1:7722 (s2)".into()],
            services: BTreeMap::from([("EventLog".into(), "up".into()), ("Spooler".into(), "down".into())]),
            process_names: BTreeMap::from([(100, "init".into()), (200, "old".into())]),
            anomaly_keys: vec!["services:SERVICE_NOT_CRASHED:Spooler".into()],
        };

        let clean = HostDiff::between(&base, &base);
        assert!(clean.clean);
        assert_eq!(clean.dram_delta_mb, 0);

        let next = HostSnapshot {
            timestamp_ms: 2_000,
            hostname: "node-zero".into(),
            dram_used_mb: 8_512,
            vram_used_mb: 1_500,
            sockets: vec![
                "tcp 127.0.0.1:7722 (s2)".into(),
                "tcp 0.0.0.0:8080 (nginx)".into(),
            ],
            services: BTreeMap::from([("EventLog".into(), "up".into()), ("Spooler".into(), "up".into())]),
            process_names: BTreeMap::from([(100, "init".into()), (300, "nginx".into())]),
            anomaly_keys: Vec::new(),
        };

        let diff = HostDiff::between(&base, &next);
        assert!(!diff.clean);
        assert_eq!(diff.dram_delta_mb, 512);
        assert_eq!(diff.vram_delta_mb, -500);
        assert_eq!(diff.sockets_added, vec!["tcp 0.0.0.0:8080 (nginx)"]);
        assert!(diff.sockets_removed.is_empty());
        assert_eq!(
            diff.services_changed,
            vec![ServiceDelta {
                id: "Spooler".into(),
                before: "down".into(),
                after: "up".into(),
            }]
        );
        assert_eq!(diff.processes_added, vec!["nginx (pid 300)"]);
        assert_eq!(diff.processes_removed, vec!["old (pid 200)"]);
        assert!(diff.anomalies_added.is_empty());
        assert_eq!(
            diff.anomalies_removed,
            vec!["services:SERVICE_NOT_CRASHED:Spooler"]
        );
    }

    #[test]
    fn socket_exposure_and_service_semantic_synthesis() {
        assert_eq!(classify_ip_exposure("127.0.0.1"), ExposureScope::loopback);
        assert_eq!(classify_ip_exposure("::1"), ExposureScope::loopback);
        assert_eq!(classify_ip_exposure("0.0.0.0"), ExposureScope::wildcard);
        assert_eq!(classify_ip_exposure("::"), ExposureScope::wildcard);
        assert_eq!(classify_ip_exposure("192.168.1.50"), ExposureScope::lan);

        let svc = ServiceRecord::from_atom(RawServiceAtom {
            id: "Dhcp".into(),
            display_name: "DHCP Client".into(),
            description: String::new(),
            status: ServiceStatus::down,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::shared_process,
            pid: None,
            can_stop: false,
            exit_code: 1067,
            exit_code_meaning: String::new(),
            trigger_started: true,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: 2,
            dependents_running: 0,
            working_set_mb: 0,
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: "svchost.exe -k LocalServiceNetworkRestricted".into(),
            account: "NT Authority\\LocalService".into(),
            caller_elevated: false,
        });
        assert_eq!(svc.category, ServiceCategory::network);
        assert!(svc.autostart);
        assert!(svc.crashed);
        assert!(svc.trigger_started);
        assert!(svc.elevation_required);
        assert!(!svc.description.is_empty());
        assert!(svc.exit_code_meaning.contains("ERROR_PROCESS_ABORTED"));

        // ServiceVerb enable/disable parsing & labels
        assert_eq!(ServiceVerb::parse("enable"), Some(ServiceVerb::enable));
        assert_eq!(ServiceVerb::parse("disable"), Some(ServiceVerb::disable));
        assert_eq!(ServiceVerb::enable.as_str(), "enable");
        assert_eq!(ServiceVerb::disable.as_str(), "disable");
        assert_eq!(ServiceVerb::enable.expected_post_state_label(), "auto");
        assert_eq!(ServiceVerb::disable.expected_post_state_label(), "disabled");
        assert_eq!(ServiceVerb::start.expected_post_state_label(), "up");
        assert_eq!(ServiceVerb::stop.expected_post_state_label(), "down");
    }

    #[test]
    fn namespace_path_parse_handles_canonical_monikers_singular_slash_and_brackets() {
        // Canonical & Wave-1/Wave-2 monikers
        let p = NamespacePath::parse("audio.volume").unwrap();
        assert_eq!(p.canonical, "system.audio.volume");
        assert_eq!(p.collection, None);
        assert_eq!(p.item_key, None);
        assert_eq!(p.member, None);

        assert_eq!(
            NamespacePath::parse("system.audio.volume").unwrap(),
            p
        );
        assert_eq!(
            NamespacePath::parse("time.utc").unwrap().canonical,
            "system.clock.utc"
        );
        assert_eq!(
            NamespacePath::parse("clock").unwrap().canonical,
            "system.clock"
        );
        assert_eq!(
            NamespacePath::parse("clip.mime").unwrap().canonical,
            "system.clipboard.mime"
        );
        assert_eq!(
            NamespacePath::parse("clipboard").unwrap().canonical,
            "system.clipboard"
        );
        assert_eq!(
            NamespacePath::parse("appearance.background.image").unwrap().canonical,
            "system.appearance.background.image"
        );

        // Wave-2 monikers registered from Day 1
        assert_eq!(NamespacePath::parse("power").unwrap().canonical, "system.power");
        assert_eq!(NamespacePath::parse("display").unwrap().canonical, "system.display");
        assert_eq!(NamespacePath::parse("displays").unwrap().canonical, "system.display");
        assert_eq!(NamespacePath::parse("screen").unwrap().canonical, "system.display");
        assert_eq!(NamespacePath::parse("screens").unwrap().canonical, "system.display");
        assert_eq!(NamespacePath::parse("network").unwrap().canonical, "system.network");
        assert_eq!(NamespacePath::parse("net").unwrap().canonical, "system.network");
        assert_eq!(NamespacePath::parse("notify").unwrap().canonical, "system.notify");

        // Singular audio.device -> system.audio.devices, while .playback/.recording stay untouched
        assert_eq!(
            NamespacePath::parse("audio.device").unwrap().canonical,
            "system.audio.devices"
        );
        assert_eq!(
            NamespacePath::parse("system.audio.device").unwrap().canonical,
            "system.audio.devices"
        );
        assert_eq!(
            NamespacePath::parse("audio.device.playback").unwrap().canonical,
            "system.audio.device.playback"
        );
        assert_eq!(
            NamespacePath::parse("system.audio.device.recording").unwrap().canonical,
            "system.audio.device.recording"
        );

        // Slash-keyed collection items + member
        let slash_member = NamespacePath::parse("audio.devices.playback/stereo-mix.volume").unwrap();
        assert_eq!(
            slash_member.canonical,
            "system.audio.devices.playback/stereo-mix.volume"
        );
        assert_eq!(
            slash_member.collection.as_deref(),
            Some("system.audio.devices.playback")
        );
        assert_eq!(slash_member.item_key.as_deref(), Some("stereo-mix"));
        assert_eq!(slash_member.member.as_deref(), Some("volume"));

        // Slash-keyed collection item without member
        let slash_item = NamespacePath::parse("audio.devices.playback/stereo-mix").unwrap();
        assert_eq!(
            slash_item.canonical,
            "system.audio.devices.playback/stereo-mix"
        );
        assert_eq!(
            slash_item.collection.as_deref(),
            Some("system.audio.devices.playback")
        );
        assert_eq!(slash_item.item_key.as_deref(), Some("stereo-mix"));
        assert_eq!(slash_item.member, None);

        // Bracket sugar produces identical canonical NamespacePath
        let bracket_member =
            NamespacePath::parse("audio.devices.playback[stereo-mix].volume").unwrap();
        assert_eq!(bracket_member, slash_member);

        let bracket_item = NamespacePath::parse("audio.devices.playback[stereo-mix]").unwrap();
        assert_eq!(bracket_item, slash_item);

        // Invalid paths
        for bad in [
            "",
            "   ",
            "system",
            "system.",
            "foo.bar",
            "audio..volume",
            ".audio.volume",
            "audio.devices.playback/",
            "audio.devices.playback/a/b",
            "audio.devices.playback/stereo-mix.",
            "audio.devices.playback[]",
            "audio.devices.playback[stereo-mix",
            "audio.devices.playback[stereo-mix]volume",
            "audio.devices.playback/a[b]",
            "audio .volume",
        ] {
            assert!(
                NamespacePath::parse(bad).is_err(),
                "expected invalid namespace path `{bad}` to fail"
            );
        }
    }

    #[test]
    fn normalize_color_token_supports_hex_and_css_names() {
        assert_eq!(normalize_color_token("#ffffff").unwrap(), "#ffffff");
        assert_eq!(normalize_color_token("FFFFFF").unwrap(), "#ffffff");
        assert_eq!(normalize_color_token("fff").unwrap(), "#ffffff");
        assert_eq!(normalize_color_token("#0f8").unwrap(), "#00ff88");
        assert_eq!(normalize_color_token("1E1E2E").unwrap(), "#1e1e2e");
        assert_eq!(normalize_color_token("white").unwrap(), "#ffffff");
        assert_eq!(normalize_color_token("black").unwrap(), "#000000");
        assert_eq!(normalize_color_token("red").unwrap(), "#ff0000");
        assert_eq!(normalize_color_token("green").unwrap(), "#008000");
        assert_eq!(normalize_color_token("blue").unwrap(), "#0000ff");
        assert_eq!(normalize_color_token("copper").unwrap(), "#b87333");
        assert_eq!(normalize_color_token("slate").unwrap(), "#708090");
        assert_eq!(normalize_color_token("amber").unwrap(), "#ffbf00");
        assert_eq!(normalize_color_token("teal").unwrap(), "#008080");
        assert_eq!(normalize_color_token("gray").unwrap(), "#808080");
        assert_eq!(normalize_color_token("grey").unwrap(), "#808080");

        assert!(normalize_color_token("").is_err());
        assert!(normalize_color_token("zzzzzz").is_err());
        assert!(normalize_color_token("#12345").is_err());
        assert!(normalize_color_token("not-a-color").is_err());
    }

    #[test]
    fn trust_ring_ordering_parsing_and_allows_matrix() {
        assert!(TrustRing::Off < TrustRing::Local);
        assert!(TrustRing::Local < TrustRing::Mesh);
        assert!(TrustRing::Mesh < TrustRing::Lan);

        assert_eq!(TrustRing::Off.as_str(), "off");
        assert_eq!(TrustRing::Local.as_str(), "local");
        assert_eq!(TrustRing::Mesh.as_str(), "mesh");
        assert_eq!(TrustRing::Lan.as_str(), "lan");

        assert_eq!(TrustRing::parse_str("off"), Some(TrustRing::Off));
        assert_eq!(TrustRing::parse_str("LOCAL"), Some(TrustRing::Local));
        assert_eq!(TrustRing::parse_str("mesh"), Some(TrustRing::Mesh));
        assert_eq!(TrustRing::parse_str("lan"), Some(TrustRing::Lan));
        assert_eq!(TrustRing::parse_str("bogus"), None);

        // Off ceiling denies everyone
        for caller in [TrustRing::Off, TrustRing::Local, TrustRing::Mesh, TrustRing::Lan] {
            assert!(!TrustRing::Off.allows(caller));
        }

        // Local ceiling allows only Local
        assert!(!TrustRing::Local.allows(TrustRing::Off));
        assert!(TrustRing::Local.allows(TrustRing::Local));
        assert!(!TrustRing::Local.allows(TrustRing::Mesh));
        assert!(!TrustRing::Local.allows(TrustRing::Lan));

        // Mesh ceiling allows Local & Mesh, denies Lan & Off
        assert!(!TrustRing::Mesh.allows(TrustRing::Off));
        assert!(TrustRing::Mesh.allows(TrustRing::Local));
        assert!(TrustRing::Mesh.allows(TrustRing::Mesh));
        assert!(!TrustRing::Mesh.allows(TrustRing::Lan));

        // Lan ceiling allows Local, Mesh, Lan, denies Off
        assert!(!TrustRing::Lan.allows(TrustRing::Off));
        assert!(TrustRing::Lan.allows(TrustRing::Local));
        assert!(TrustRing::Lan.allows(TrustRing::Mesh));
        assert!(TrustRing::Lan.allows(TrustRing::Lan));
    }

    #[test]
    fn capability_policy_prefix_matching_builtin_privacy_and_read_only_clamp() {
        let policy = CapabilityPolicy::default();
        assert_eq!(policy.posture, PolicyPosture::TrustedMesh);

        // Default TrustedMesh posture
        assert_eq!(
            policy.effective_ceiling("system.audio.volume", PolicyVerb::Read, false),
            TrustRing::Mesh
        );
        assert_eq!(
            policy.effective_ceiling("system.audio.volume", PolicyVerb::Write, false),
            TrustRing::Local
        );
        assert_eq!(
            policy.effective_ceiling("system.clock.sync", PolicyVerb::Run, false),
            TrustRing::Local
        );

        // Built-in privacy & safety overrides
        assert_eq!(
            policy.effective_ceiling("system.clipboard", PolicyVerb::Read, false),
            TrustRing::Local
        );
        assert_eq!(
            policy.effective_ceiling("system.clipboard", PolicyVerb::Stream, false),
            TrustRing::Off
        );
        assert_eq!(
            policy.effective_ceiling("system.clipboard.mime", PolicyVerb::Read, false),
            TrustRing::Local
        );
        assert_eq!(
            policy.effective_ceiling("system.audio.devices.recording", PolicyVerb::Read, false),
            TrustRing::Local
        );
        assert_eq!(
            policy.effective_ceiling("system.audio.devices.recording", PolicyVerb::Stream, false),
            TrustRing::Local
        );
        // Slash-keyed item strips `/item_key...` and matches longest prefix!
        assert_eq!(
            policy.effective_ceiling(
                "system.audio.devices.recording/yeti.spectrum",
                PolicyVerb::Stream,
                false
            ),
            TrustRing::Local
        );
        assert_eq!(
            policy.effective_ceiling("system.audio.spectrum", PolicyVerb::Stream, false),
            TrustRing::Mesh
        );
        assert_eq!(
            policy.effective_ceiling("system.power.reboot", PolicyVerb::Run, false),
            TrustRing::Local
        );

        // Check denials & allowances
        assert!(policy
            .check("system.audio.spectrum", PolicyVerb::Stream, TrustRing::Mesh, false)
            .is_ok());
        assert!(policy
            .check("system.audio.spectrum", PolicyVerb::Stream, TrustRing::Lan, false)
            .is_err());
        assert!(policy
            .check(
                "system.audio.devices.recording/yeti.spectrum",
                PolicyVerb::Stream,
                TrustRing::Mesh,
                false
            )
            .is_err());
        // Under default TrustedMesh, power.reboot allows Local, denies Mesh & Lan
        assert!(policy
            .check("system.power.reboot", PolicyVerb::Run, TrustRing::Local, false)
            .is_ok());
        assert!(policy
            .check("system.power.reboot", PolicyVerb::Run, TrustRing::Mesh, false)
            .is_err());
        // Under TrustedMeshOps, verified Mesh callers can execute power actions while privacy rings remain Local/Off
        let ops_policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
        assert!(ops_policy
            .check("system.power.reboot", PolicyVerb::Run, TrustRing::Mesh, false)
            .is_ok());
        assert!(ops_policy
            .check("system.power.reboot", PolicyVerb::Run, TrustRing::Lan, false)
            .is_err());
        assert_eq!(
            ops_policy.effective_ceiling("system.display.capture", PolicyVerb::Read, false),
            TrustRing::Local
        );
        assert_eq!(
            ops_policy.effective_ceiling("system.clipboard", PolicyVerb::Stream, false),
            TrustRing::Off
        );

        // Read-only clamp forces Write and Run to Off while preserving Read & Stream
        assert_eq!(
            policy.effective_ceiling("system.audio.volume", PolicyVerb::Write, true),
            TrustRing::Off
        );
        assert_eq!(
            policy.effective_ceiling("system.clock.sync", PolicyVerb::Run, true),
            TrustRing::Off
        );
        assert_eq!(
            policy.effective_ceiling("system.audio.volume", PolicyVerb::Read, true),
            TrustRing::Mesh
        );
        assert!(policy
            .check("system.audio.volume", PolicyVerb::Write, TrustRing::Local, true)
            .is_err());

        // Longest-prefix precedence over shorter prefix
        let mut custom = CapabilityPolicy::for_posture(PolicyPosture::OpenLanRead);
        assert_eq!(
            custom.effective_ceiling("system.clock.utc", PolicyVerb::Read, false),
            TrustRing::Lan
        );
        // Built-in privacy overrides survive posture change
        assert_eq!(
            custom.effective_ceiling("system.clipboard", PolicyVerb::Read, false),
            TrustRing::Local
        );
        custom.overrides.insert(
            "system.audio".into(),
            NamespaceRule {
                read: Some(TrustRing::Local),
                ..Default::default()
            },
        );
        custom.overrides.insert(
            "system.audio.volume".into(),
            NamespaceRule {
                read: Some(TrustRing::Lan),
                ..Default::default()
            },
        );
        assert_eq!(
            custom.effective_ceiling("system.audio.muted", PolicyVerb::Read, false),
            TrustRing::Local
        );
        assert_eq!(
            custom.effective_ceiling("system.audio.volume", PolicyVerb::Read, false),
            TrustRing::Lan
        );

        // Exposure summary formatting
        assert_eq!(
            policy.effective_exposure_summary("system.audio.volume", NamespaceAccess::Rw, false, false),
            "r:mesh w:local"
        );
        assert_eq!(
            policy.effective_exposure_summary("system.audio.spectrum", NamespaceAccess::Ro, true, false),
            "stream:mesh"
        );
        assert_eq!(
            policy.effective_exposure_summary("system.clipboard", NamespaceAccess::Rw, false, false),
            "r:local w:local"
        );
        assert_eq!(
            policy.effective_exposure_summary("system.power.reboot", NamespaceAccess::Exec, false, false),
            "run:local"
        );
    }

    #[test]
    fn audio_channel_layout_and_spectrum_options_validation() {
        assert_eq!(AudioChannelLayout::parse_str("mono").unwrap(), AudioChannelLayout::Mono);
        assert_eq!(AudioChannelLayout::parse_str("stereo").unwrap(), AudioChannelLayout::Stereo);
        assert_eq!(AudioChannelLayout::parse_str("quad").unwrap(), AudioChannelLayout::Quad);
        assert_eq!(AudioChannelLayout::parse_str("5.1").unwrap(), AudioChannelLayout::Surround51);
        assert_eq!(AudioChannelLayout::parse_str("7.1").unwrap(), AudioChannelLayout::Surround71);
        assert_eq!(AudioChannelLayout::parse_str("native").unwrap(), AudioChannelLayout::Native);
        assert!(AudioChannelLayout::parse_str("9.2").is_err());

        assert_eq!(AudioChannelLayout::Mono.channel_count(), Some(1));
        assert_eq!(AudioChannelLayout::Stereo.channel_count(), Some(2));
        assert_eq!(AudioChannelLayout::Quad.channel_count(), Some(4));
        assert_eq!(AudioChannelLayout::Surround51.channel_count(), Some(6));
        assert_eq!(AudioChannelLayout::Surround71.channel_count(), Some(8));
        assert_eq!(AudioChannelLayout::Native.channel_count(), None);

        assert_eq!(AudioChannelLayout::labels_for_count(1), vec!["mono"]);
        assert_eq!(AudioChannelLayout::labels_for_count(2), vec!["left", "right"]);
        assert_eq!(AudioChannelLayout::labels_for_count(4), vec!["fl", "fr", "rl", "rr"]);
        assert_eq!(
            AudioChannelLayout::labels_for_count(6),
            vec!["fl", "fr", "fc", "lfe", "rl", "rr"]
        );
        assert_eq!(
            AudioChannelLayout::labels_for_count(8),
            vec!["fl", "fr", "fc", "lfe", "rl", "rr", "sl", "sr"]
        );
        assert_eq!(AudioChannelLayout::labels_for_count(3), vec!["ch0", "ch1", "ch2"]);

        assert_eq!(AudioChannelLayout::from_channel_count(1), AudioChannelLayout::Mono);
        assert_eq!(AudioChannelLayout::from_channel_count(2), AudioChannelLayout::Stereo);
        assert_eq!(AudioChannelLayout::from_channel_count(6), AudioChannelLayout::Surround51);
        assert_eq!(AudioChannelLayout::from_channel_count(8), AudioChannelLayout::Surround71);
        assert_eq!(AudioChannelLayout::from_channel_count(12), AudioChannelLayout::Native);

        let def = SpectrumOptions::default();
        assert_eq!(def.layout, AudioChannelLayout::Mono);
        assert_eq!(def.bins, 24);
        for valid in [3, 8, 16, 24, 32] {
            assert_eq!(SpectrumOptions::validate_bins(valid).unwrap(), valid);
        }
        for bad in [0, 1, 2, 4, 12, 64] {
            assert!(SpectrumOptions::validate_bins(bad).is_err());
        }

        // Backwards-compatible AudioDeviceRecord JSON without new fields
        let legacy_audio = serde_json::json!({
            "id": "spk-0",
            "native_id": "native-0",
            "name": "Speakers",
            "direction": "playback",
            "is_default": true,
            "connected": true,
            "volume": 0.5,
            "muted": false
        });
        let rec: AudioDeviceRecord = serde_json::from_value(legacy_audio).unwrap();
        assert_eq!(rec.channels, 2);
        assert_eq!(rec.layout, "stereo");
        assert_eq!(rec.sample_rate_hz, 48_000);
    }

    #[test]
    fn display_types_namespace_paths_and_privacy_policy_defaults() {
        // DisplayColorMode
        assert_eq!(DisplayColorMode::default(), DisplayColorMode::Rgb);
        assert_eq!(DisplayColorMode::Rgb.as_str(), "rgb");
        assert_eq!(DisplayColorMode::Gray.as_str(), "gray");
        assert_eq!(DisplayColorMode::parse_str("rgb").unwrap(), DisplayColorMode::Rgb);
        assert_eq!(DisplayColorMode::parse_str("COLOR").unwrap(), DisplayColorMode::Rgb);
        assert_eq!(DisplayColorMode::parse_str("gray").unwrap(), DisplayColorMode::Gray);
        assert_eq!(DisplayColorMode::parse_str("grey").unwrap(), DisplayColorMode::Gray);
        assert_eq!(DisplayColorMode::parse_str("grayscale").unwrap(), DisplayColorMode::Gray);
        assert!(DisplayColorMode::parse_str("cmyk").is_err());

        // DisplayCompression
        assert_eq!(DisplayCompression::default(), DisplayCompression::Auto);
        assert_eq!(DisplayCompression::Auto.as_str(), "auto");
        assert_eq!(DisplayCompression::Lossless.as_str(), "lossless");
        assert_eq!(DisplayCompression::Lossy.as_str(), "lossy");
        assert_eq!(DisplayCompression::None.as_str(), "none");
        assert_eq!(
            DisplayCompression::parse_str("auto").unwrap(),
            DisplayCompression::Auto
        );
        assert_eq!(
            DisplayCompression::parse_str("lossless").unwrap(),
            DisplayCompression::Lossless
        );
        assert_eq!(
            DisplayCompression::parse_str("PNG").unwrap(),
            DisplayCompression::Lossless
        );
        assert_eq!(
            DisplayCompression::parse_str("lossy").unwrap(),
            DisplayCompression::Lossy
        );
        assert_eq!(
            DisplayCompression::parse_str("jpeg").unwrap(),
            DisplayCompression::Lossy
        );
        assert_eq!(
            DisplayCompression::parse_str("jpg").unwrap(),
            DisplayCompression::Lossy
        );
        assert_eq!(
            DisplayCompression::parse_str("none").unwrap(),
            DisplayCompression::None
        );
        assert_eq!(
            DisplayCompression::parse_str("raw").unwrap(),
            DisplayCompression::None
        );
        assert!(DisplayCompression::parse_str("webp").is_err());

        // DisplayCaptureOptions
        let def = DisplayCaptureOptions::default();
        assert_eq!(def.width, None);
        assert_eq!(def.mode, DisplayColorMode::Rgb);
        assert_eq!(def.compression, DisplayCompression::Auto);
        let prev = DisplayCaptureOptions::preview();
        assert_eq!(prev.width, Some(320));
        assert_eq!(prev.mode, DisplayColorMode::Rgb);
        assert_eq!(prev.compression, DisplayCompression::Auto);
        let stream_def = DisplayCaptureOptions::stream_default();
        assert_eq!(stream_def.width, Some(256));
        assert_eq!(stream_def.mode, DisplayColorMode::Rgb);
        assert_eq!(stream_def.compression, DisplayCompression::Auto);
        assert_eq!(DisplayCaptureOptions::validate_width(32).unwrap(), 32);
        assert_eq!(DisplayCaptureOptions::validate_width(3840).unwrap(), 3840);
        assert!(DisplayCaptureOptions::validate_width(31).is_err());
        assert!(DisplayCaptureOptions::validate_width(3841).is_err());

        // DisplayPreviewFrame -> DisplayPreviewScalar preserves encoder column for LinqR
        let sample_frame = DisplayPreviewFrame {
            monitor_id: "mon-1".into(),
            ts_ms: 42,
            width: 320,
            height: 180,
            native_width: 1920,
            native_height: 1080,
            mode: "rgb".into(),
            mime: "image/png".into(),
            encoder: "rust/deflate-png".into(),
            bytes: 1234,
            motion: 0.05,
            changed_pct: 12.5,
            luma: 0.5,
            dominant_color: "#224466".into(),
            data_b64: String::new(),
        };
        let scalar = sample_frame.to_scalar();
        assert_eq!(scalar.encoder, "rust/deflate-png");
        assert!(
            DisplayPreviewFrame::schema()
                .columns
                .iter()
                .any(|c| c.path == ["encoder"])
        );

        // NamespacePath::parse for display.*/screen.* & singular display.monitor
        assert_eq!(
            NamespacePath::parse("display.capture").unwrap().canonical,
            "system.display.capture"
        );
        assert_eq!(
            NamespacePath::parse("screen.capture").unwrap().canonical,
            "system.display.capture"
        );
        assert_eq!(
            NamespacePath::parse("screens.preview").unwrap().canonical,
            "system.display.preview"
        );
        assert_eq!(
            NamespacePath::parse("displays.preview").unwrap().canonical,
            "system.display.preview"
        );
        assert_eq!(
            NamespacePath::parse("display.monitor").unwrap().canonical,
            "system.display.monitors"
        );
        assert_eq!(
            NamespacePath::parse("screen.monitor").unwrap().canonical,
            "system.display.monitors"
        );
        assert_eq!(
            NamespacePath::parse("system.display.monitor").unwrap().canonical,
            "system.display.monitors"
        );
        // Singular display.monitor followed by .member or /key is NOT remapped
        assert_eq!(
            NamespacePath::parse("display.monitor.primary").unwrap().canonical,
            "system.display.monitor.primary"
        );
        assert_eq!(
            NamespacePath::parse("display.monitor/mon-1").unwrap().canonical,
            "system.display.monitor/mon-1"
        );

        // Per-monitor slash addressing: screen.capture/mon-2 & display.capture/mon-1
        let slash_screen = NamespacePath::parse("screen.capture/mon-2").unwrap();
        assert_eq!(slash_screen.canonical, "system.display.capture/mon-2");
        assert_eq!(slash_screen.collection.as_deref(), Some("system.display.capture"));
        assert_eq!(slash_screen.item_key.as_deref(), Some("mon-2"));
        assert_eq!(slash_screen.member, None);
        assert_eq!(slash_screen.display_capture_target(), Some((Some("mon-2"), false)));

        let slash_disp = NamespacePath::parse("display.capture/mon-1").unwrap();
        assert_eq!(slash_disp.canonical, "system.display.capture/mon-1");
        assert_eq!(slash_disp.display_capture_target(), Some((Some("mon-1"), false)));

        let slash_prev = NamespacePath::parse("screen.preview/mon-2").unwrap();
        assert_eq!(slash_prev.canonical, "system.display.preview/mon-2");
        assert_eq!(slash_prev.display_capture_target(), Some((Some("mon-2"), true)));

        let keyed_cap = NamespacePath::parse("display.monitors/mon-1.capture").unwrap();
        assert_eq!(keyed_cap.canonical, "system.display.monitors/mon-1.capture");
        assert_eq!(keyed_cap.collection.as_deref(), Some("system.display.monitors"));
        assert_eq!(keyed_cap.item_key.as_deref(), Some("mon-1"));
        assert_eq!(keyed_cap.member.as_deref(), Some("capture"));
        assert_eq!(keyed_cap.display_capture_target(), Some((Some("mon-1"), false)));

        let keyed_prev = NamespacePath::parse("display.monitors[mon-2].preview").unwrap();
        assert_eq!(keyed_prev.canonical, "system.display.monitors/mon-2.preview");
        assert_eq!(keyed_prev.collection.as_deref(), Some("system.display.monitors"));
        assert_eq!(keyed_prev.item_key.as_deref(), Some("mon-2"));
        assert_eq!(keyed_prev.member.as_deref(), Some("preview"));
        assert_eq!(keyed_prev.display_capture_target(), Some((Some("mon-2"), true)));

        // Descriptors helper
        let descs = display_namespace_descriptors("test/dxgi");
        assert_eq!(descs.len(), 4);
        assert_eq!(descs[0].namespace, "system.display");
        assert_eq!(descs[1].namespace, "system.display.monitors");
        assert_eq!(descs[1].item_properties.len(), 2);
        assert_eq!(descs[1].item_properties[0].name, "capture");
        assert_eq!(descs[2].namespace, "system.display.capture");
        assert_eq!(descs[2].sensitivity, NamespaceSensitivity::Secret);
        assert_eq!(descs[3].namespace, "system.display.preview");
        assert_eq!(
            descs[3].summary,
            "Color thumbnail alias for system.display.capture width=320 mode=rgb."
        );

        // CapabilityPolicy default local privacy enforcement
        for posture in [
            PolicyPosture::LocalOnly,
            PolicyPosture::TrustedMesh,
            PolicyPosture::OpenLanRead,
        ] {
            let policy = CapabilityPolicy::for_posture(posture);
            for ns in [
                "system.display.capture",
                "system.display.capture/mon-1",
                "system.display.capture/mon-2",
                "system.display.preview",
                "system.display.preview/mon-2",
                "system.display.monitors/mon-1.capture",
                "system.display.monitors/mon-2.preview",
            ] {
                assert_eq!(
                    policy.effective_ceiling(ns, PolicyVerb::Read, false),
                    TrustRing::Local,
                    "expected Local read ceiling on `{ns}` for {posture}"
                );
                assert_eq!(
                    policy.effective_ceiling(ns, PolicyVerb::Stream, false),
                    TrustRing::Local,
                    "expected Local stream ceiling on `{ns}` for {posture}"
                );
                assert!(policy.check(ns, PolicyVerb::Read, TrustRing::Local, false).is_ok());
                assert!(policy.check(ns, PolicyVerb::Read, TrustRing::Mesh, false).is_err());
                assert!(policy.check(ns, PolicyVerb::Stream, TrustRing::Mesh, false).is_err());
            }
        }
        // Listing monitors remains governed by posture (Mesh under TrustedMesh)
        let def_policy = CapabilityPolicy::default();
        assert_eq!(
            def_policy.effective_ceiling("system.display.monitors", PolicyVerb::Read, false),
            TrustRing::Mesh
        );
    }

    #[test]
    fn system_events_record_monikers_and_descriptor() {
        assert!(is_namespace_moniker("events"));
        assert!(is_namespace_moniker("event"));
        assert_eq!(expand_namespace_moniker("events"), Some("system.events"));
        assert_eq!(expand_namespace_moniker("event"), Some("system.events"));
        assert_eq!(monikers_for_namespace("system.events"), vec!["events", "event"]);

        assert_eq!(
            NamespacePath::parse("events").unwrap().canonical,
            "system.events"
        );
        assert_eq!(
            NamespacePath::parse("event").unwrap().canonical,
            "system.events"
        );
        assert_eq!(
            NamespacePath::parse("system.events").unwrap().canonical,
            "system.events"
        );

        let schema = SystemEventRecord::schema();
        let cols: Vec<String> = schema.columns.iter().map(|c| c.path.join(".")).collect();
        assert_eq!(
            cols,
            vec!["id", "ts_ms", "category", "event", "target", "detail", "source"]
        );

        let desc = system_events_descriptor("win32/events");
        assert_eq!(desc.namespace, "system.events");
        assert_eq!(desc.monikers, "events,event");
        assert_eq!(desc.kind, NamespaceKind::Stream);
        assert_eq!(desc.access, NamespaceAccess::Ro);
        assert_eq!(desc.value_type, "stream<SystemEventRecord>");
        assert_eq!(desc.backend, "win32/events");
    }

    #[test]
    fn system_file_read_policy_is_strictly_local_across_all_postures() {
        for posture in [
            PolicyPosture::LocalOnly,
            PolicyPosture::TrustedMesh,
            PolicyPosture::OpenLanRead,
        ] {
            let policy = CapabilityPolicy::for_posture(posture);
            assert_eq!(
                policy.effective_ceiling("system.file.read", PolicyVerb::Read, false),
                TrustRing::Local,
                "expected Local read ceiling on system.file.read for {posture}"
            );
            assert_eq!(
                policy.effective_ceiling("system.file.read", PolicyVerb::Stream, false),
                TrustRing::Local,
                "expected Local stream ceiling on system.file.read for {posture}"
            );
            assert!(policy
                .check("system.file.read", PolicyVerb::Stream, TrustRing::Local, false)
                .is_ok());
            assert!(policy
                .check("system.file.read", PolicyVerb::Stream, TrustRing::Mesh, false)
                .is_err());
            assert!(policy
                .check("system.file.read", PolicyVerb::Stream, TrustRing::Lan, false)
                .is_err());
        }
    }
}
