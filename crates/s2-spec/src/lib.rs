#![forbid(unsafe_code)]

pub mod domains;
pub mod receipt;
pub mod schema;

pub use domains::*;
pub use receipt::*;
pub use schema::*;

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
            .run()
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "usb-ssd-1");

        let violations = (&devices).audit(&DeviceRecord::policy()).run().unwrap();
        assert_eq!(violations.len(), 2);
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
}
