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
    fn stage2_device_synthesis_and_policy_audit_work() {
        let healthy_gpu = DeviceRecord::from_atom(RawDeviceAtom {
            id: "gpu-0".into(),
            name: "RTX 4090".into(),
            class: DeviceClass::gpu,
            vendor: "NVIDIA".into(),
            bus_family: BusFamily::pci,
            port_form: PortForm::card_edge,
            present_driver: true,
            problem_code: 0,
            speed_mbps: Some(32_000),
            max_mbps: Some(32_000),
            vram_mb: Some(24_576),
            driver_service: Some("nvlddmkm".into()),
            export_target: Some("memory/vram-gpu-0".into()),
            native_instance_id: "PCI\\VEN_10DE".into(),
        });
        let bottlenecked_ssd = DeviceRecord::from_atom(RawDeviceAtom {
            id: "usb-ssd-1".into(),
            name: "NVMe USB-C Enclosure".into(),
            class: DeviceClass::storage,
            vendor: "Realtek".into(),
            bus_family: BusFamily::usb,
            port_form: PortForm::type_c,
            present_driver: true,
            problem_code: 0,
            speed_mbps: Some(480),
            max_mbps: Some(10_000),
            vram_mb: None,
            driver_service: Some("USBSTOR".into()),
            export_target: Some("storage/e".into()),
            native_instance_id: "USB\\VID_0BDA".into(),
        });

        assert_eq!(healthy_gpu.port.connector, ConnectorType::pcie);
        assert!(!healthy_gpu.bus.bottlenecked);
        assert_eq!(bottlenecked_ssd.port.connector, ConnectorType::usb_c);
        assert!(bottlenecked_ssd.bus.bottlenecked);

        let devices = vec![healthy_gpu, bottlenecked_ssd];
        let hits = (&devices)
            .query(|d| d.port.connector == ConnectorType::usb_c && d.bus.bottlenecked)
            .run()
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "usb-ssd-1");

        let violations = (&devices).audit(&DeviceRecord::policy()).run().unwrap();
        assert_eq!(violations.len(), 1);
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
            binary_path: "svchost.exe -k LocalServiceNetworkRestricted".into(),
            account: "NT Authority\\LocalService".into(),
            caller_elevated: false,
        });
        assert_eq!(svc.category, ServiceCategory::network);
        assert!(svc.autostart);
        assert!(svc.crashed);
        assert!(svc.elevation_required);
        assert!(!svc.description.is_empty());
    }
}
