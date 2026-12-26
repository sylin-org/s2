use super::*;

#[cfg(feature = "media")]
static FIXTURE_DISPLAY_FRAME: AtomicU64 = AtomicU64::new(0);

/// Deterministic Stage-1 hardware fixture adapter for unit and conformance tests.
pub struct FixtureAdapter;

impl PlatformAdapter for FixtureAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: "fixture/windows-sim".into(),
            os_family: "windows".into(),
            arch: "x86_64".into(),
            caller_user: "leo".into(),
            elevation: ElevationLevel::standard,
            capabilities: vec![
                "dxgi_vram".into(),
                "win32_scm".into(),
                "setupapi_topology".into(),
                "iphelper_sockets".into(),
                "ntfs_vss".into(),
            ],
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        Ok(HostFacts {
            hostname: "node-zero".into(),
            os_family: "windows".into(),
            os_version: "Windows 11 Pro".into(),
            kernel_build: "26100".into(),
            arch: "x86_64".into(),
            cpu_brand: "AMD Ryzen 9 7950X".into(),
            physical_cores: 16,
            logical_cpus: 32,
            cpu_usage_ratio: 0.14,
            uptime_secs: 86_400,
        })
    }

    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        Ok(vec![
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "dram-system".into(),
                name: "System Physical DRAM".into(),
                medium: MemoryMedium::dram,
                adapter: "system".into(),
                total_mb: 65_536,
                used_mb: 24_576,
                available_mb: 40_960,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "vram-gpu-0".into(),
                name: "NVIDIA GeForce RTX 4090 Dedicated VRAM".into(),
                medium: MemoryMedium::vram,
                adapter: "NVIDIA GeForce RTX 4090".into(),
                total_mb: 24_576,
                used_mb: 4_096,
                available_mb: 20_480,
            }),
            MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "shared-gpu-0".into(),
                name: "NVIDIA GeForce RTX 4090 Shared System Aperture".into(),
                medium: MemoryMedium::shared_gpu,
                adapter: "NVIDIA GeForce RTX 4090".into(),
                total_mb: 32_768,
                used_mb: 512,
                available_mb: 32_256,
            }),
        ])
    }

    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        Ok(vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: "c".into(),
            mount: "C:\\".into(),
            label: "System".into(),
            filesystem: "NTFS".into(),
            bus: BusFamily::nvme,
            removable: false,
            readonly: false,
            total_mb: 1_953_514,
            available_mb: 912_400,
        })])
    }

    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        let devs = vec![
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "gpu-0".into(),
                parent_id: None,
                name: "NVIDIA GeForce RTX 4090".into(),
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
                native_instance_id: "PCI\\VEN_10DE&DEV_2684".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "disk-ctrl-0".into(),
                parent_id: None,
                name: "Standard NVM Express Controller".into(),
                class: DeviceClass::storage,
                vendor: "Samsung".into(),
                bus_family: BusFamily::nvme,
                port_form: PortForm::m2,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(64_000),
                max_mbps: Some(64_000),
                link_detail: Some("PCIe Gen4 x4".into()),
                vram_mb: None,
                driver_service: Some("stornvme".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: None,
                native_instance_id: "PCI\\VEN_144D&DEV_A80C".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "disk-1".into(),
                parent_id: Some("disk-ctrl-0".into()),
                name: "Samsung SSD 990 PRO 2TB".into(),
                class: DeviceClass::storage,
                vendor: "Samsung".into(),
                bus_family: BusFamily::nvme,
                port_form: PortForm::m2,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(64_000),
                max_mbps: Some(64_000),
                link_detail: Some("PCIe Gen4 x4".into()),
                vram_mb: None,
                driver_service: Some("disk".into()),
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: Some("storage/c".into()),
                native_instance_id: "SCSI\\DISK&VEN_NVME&PROD_SAMSUNG_SSD_990".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "usb-ssd-1".into(),
                parent_id: None,
                name: "Portable NVMe USB-C Enclosure".into(),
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
                driver_version: Some("10.0.26100.1882".into()),
                driver_date: Some("2024-06-21".into()),
                export_target: Some("storage/e".into()),
                native_instance_id: "USB\\VID_0BDA&PID_9210".into(),
            }),
            DeviceRecord::from_atom(RawDeviceAtom {
                id: "net-0".into(),
                parent_id: None,
                name: "Realtek PCIe 2.5GbE Family Controller".into(),
                class: DeviceClass::net,
                vendor: "Realtek".into(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(1_000),
                max_mbps: Some(2_500),
                link_detail: Some("1000 / 2500 Mbps".into()),
                vram_mb: None,
                driver_service: Some("rt25cx21".into()),
                driver_version: Some("1125.16.1123.2024".into()),
                driver_date: Some("2024-11-23".into()),
                export_target: None,
                native_instance_id: "PCI\\VEN_10EC&DEV_8125".into(),
            }),
        ];
        let exports = vec![
            DeviceExport {
                id: "exp-0".into(),
                device_id: "gpu-0".into(),
                domain: "memory".into(),
                target_id: "vram-gpu-0".into(),
            },
            DeviceExport {
                id: "exp-1".into(),
                device_id: "disk-1".into(),
                domain: "storage".into(),
                target_id: "c".into(),
            },
            DeviceExport {
                id: "exp-2".into(),
                device_id: "usb-ssd-1".into(),
                domain: "storage".into(),
                target_id: "e".into(),
            },
        ];
        Ok((devs, exports))
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let all = vec![
            ServiceRecord::from_atom(RawServiceAtom {
                id: "RpcSs".into(),
                display_name: "Remote Procedure Call (RPC)".into(),
                description: "The RPCSS service is the Service Control Manager for COM and DCOM servers.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(980),
                can_stop: false,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::reboot,
                depends_on_count: 0,
                dependents_running: 1,
                working_set_mb: 28,
                listening_ports: 1,
                exposure: ServiceExposure::wildcard,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k rpcss -p".into(),
                account: "NT AUTHORITY\\NetworkService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "EventLog".into(),
                display_name: "Windows Event Log".into(),
                description: "Manages system and structured operational event logs.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(1420),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 34,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k LocalServiceNetworkRestricted".into(),
                account: "NT AUTHORITY\\LocalService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "Dhcp".into(),
                display_name: "DHCP Client".into(),
                description: "Registers and updates IP addresses and DNS records for this host.".into(),
                status: ServiceStatus::up,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::shared_process,
                pid: Some(1512),
                can_stop: true,
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 1,
                dependents_running: 0,
                working_set_mb: 18,
                listening_ports: 1,
                exposure: ServiceExposure::lan,
                binary_path: "C:\\Windows\\System32\\svchost.exe -k LocalServiceNetworkRestricted".into(),
                account: "NT AUTHORITY\\LocalService".into(),
                caller_elevated: false,
            }),
            ServiceRecord::from_atom(RawServiceAtom {
                id: "Spooler".into(),
                display_name: "Print Spooler".into(),
                description: "Spools print jobs and handles interaction with the printer.".into(),
                status: ServiceStatus::down,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: None,
                can_stop: false,
                exit_code: 1067,
                exit_code_meaning: "ERROR_PROCESS_ABORTED: The process terminated unexpectedly".into(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 1,
                dependents_running: 0,
                working_set_mb: 0,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "C:\\Windows\\System32\\spoolsv.exe".into(),
                account: "LocalSystem".into(),
                caller_elevated: false,
            }),
        ];
        if let Some(k) = point_key {
            Ok(all
                .into_iter()
                .filter(|s| s.id.eq_ignore_ascii_case(k))
                .collect())
        } else {
            Ok(all)
        }
    }

    fn service_dependencies(&self) -> Result<Vec<ServiceDependency>, S2Error> {
        Ok(vec![
            ServiceDependency {
                id: "dep-0".into(),
                service_id: "Dhcp".into(),
                target_id: "RpcSs".into(),
                relation: DependencyRelation::Required,
            },
            ServiceDependency {
                id: "dep-1".into(),
                service_id: "Spooler".into(),
                target_id: "RpcSs".into(),
                relation: DependencyRelation::Required,
            },
        ])
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Ok(vec![ProcessRecord::from_atom(RawProcessAtom {
            pid: 4242,
            parent_pid: 1000,
            name: "s2.exe".into(),
            working_set_mb: 12,
            private_mb: 8,
            threads: 4,
            exe_path: "E:\\repo\\github\\sylin-org\\s2\\target\\debug\\s2.exe".into(),
            host_total_dram_mb: 65_536,
        })])
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Ok(vec![
            SocketBinding::from_atom(RawSocketAtom {
                protocol: SocketProto::tcp,
                local_addr: "127.0.0.1".into(),
                port: 7722,
                state: SocketState::listen,
                pid: Some(4242),
                process_name: "s2.exe".into(),
            }),
            SocketBinding::from_atom(RawSocketAtom {
                protocol: SocketProto::tcp,
                local_addr: "0.0.0.0".into(),
                port: 5432,
                state: SocketState::listen,
                pid: Some(8800),
                process_name: "postgres.exe".into(),
            }),
        ])
    }

    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Ok(vec![
            MetricSample::new("cpu.total", "compute", 0.14, 14.0, 100.0, "%", "16C/32T active compute load"),
            MetricSample::new(
                "memory.dram",
                "memory",
                round_ratio(24_576, 65_536),
                24_576.0,
                65_536.0,
                "MiB",
                "Physical DRAM utilization",
            ),
            MetricSample::new(
                "gpu.vram",
                "gpu",
                round_ratio(4_096, 24_576),
                4_096.0,
                24_576.0,
                "MiB",
                "Primary GPU dedicated VRAM utilization",
            ),
        ])
    }

    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        let svcs = self.services(Some(id))?;
        let Some(svc) = svcs.first() else {
            return Err(S2Error::NotFound {
                domain: "services".into(),
                id: id.to_owned(),
            });
        };
        let expected = verb.expected_post_state_label().to_owned();
        let pre_status = match verb {
            ServiceVerb::enable | ServiceVerb::disable => format!("{:?}", svc.start_mode),
            ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
                format!("{:?}", svc.status)
            }
        };
        let native_action = match verb {
            ServiceVerb::start => format!("sc.exe start {}", svc.id),
            ServiceVerb::stop => format!("sc.exe stop {}", svc.id),
            ServiceVerb::restart => format!("sc.exe stop {} && sc.exe start {}", svc.id, svc.id),
            ServiceVerb::enable => format!("sc.exe config {} start= auto", svc.id),
            ServiceVerb::disable => format!("sc.exe config {} start= disabled", svc.id),
        };
        let inspect_native = format!("sc.exe qc {}", svc.id);

        let impact = if matches!(
            verb,
            ServiceVerb::stop | ServiceVerb::restart | ServiceVerb::disable
        ) {
            match (self.services(None), self.service_dependencies()) {
                (Ok(all_services), Ok(deps)) => {
                    plan_service_impact(&svc.id, verb, &all_services, Ok(&deps))
                }
                (Err(err), _) | (_, Err(err)) => {
                    plan_service_impact(&svc.id, verb, &[], Err(err.to_string()))
                }
            }
        } else {
            plan_service_impact(&svc.id, verb, &[], Ok(&[]))
        };
        let blast_radius: Vec<String> = impact.primary_confirmed().to_vec();
        let blast_radius_count = blast_radius.len();
        let blast_suffix = impact
            .summary_clause()
            .map(|clause| format!("; {clause}"))
            .unwrap_or_default();

        if dry_run {
            return Ok(MutationReceipt {
                domain: "services".into(),
                entity_id: svc.id.clone(),
                verb: verb.as_str().into(),
                dry_run: true,
                outcome: ReceiptOutcome::planned_dry_run,
                converged: false,
                backend: "fixture/win32-scm".into(),
                elevation_required: svc.elevation_required,
                pre_status: pre_status.clone(),
                post_status: pre_status,
                expected_status: expected,
                elapsed_ms: 0,
                blast_radius_count,
                blast_radius,
                impact: Some(impact),
                horizontal_routes: Vec::new(),
                message: format!(
                    "Dry-run plan: would invoke Win32 SCM `{}` on `{}` ({}){}",
                    verb.as_str(),
                    svc.id,
                    if svc.elevation_required {
                        "requires administrator elevation"
                    } else {
                        "authorized under current token"
                    },
                    blast_suffix
                ),
                native_action,
                inspect_native,
            });
        }
        Ok(MutationReceipt {
            domain: "services".into(),
            entity_id: svc.id.clone(),
            verb: verb.as_str().into(),
            dry_run: false,
            outcome: ReceiptOutcome::elevation_required,
            converged: false,
            backend: "fixture/win32-scm".into(),
            elevation_required: true,
            pre_status: pre_status.clone(),
            post_status: pre_status,
            expected_status: expected,
            elapsed_ms: 1,
            blast_radius_count,
            blast_radius,
            impact: Some(impact),
            horizontal_routes: Vec::new(),
            message: format!(
                "Caller is running with standard token; mutating Win32 SCM system services requires elevation.{blast_suffix}"
            ),
            native_action,
            inspect_native,
        })
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        let mut caps = wave1_namespace_descriptors(
            "fixture/wasapi",
            "fixture/win32-dwm",
            "fixture/win32-w32time",
            "fixture/win32-clipboard",
        );
        caps.extend(display_namespace_descriptors("fixture/display"));
        caps.extend(console_descriptors("fixture/vcsa+vcsu", true, None, None));
        caps.push(system_name_descriptor("fixture/hostname"));
        caps.extend(power_namespace_descriptors("fixture/power", true));
        caps.extend(session_namespace_descriptors("fixture/session", true));
        caps.extend(substrate_namespace_descriptors("fixture/substrate", true));
        caps.extend(packages_namespace_descriptors("fixture/packages", true, true));
        caps.extend(update_namespace_descriptors("fixture/update", true));
        caps.push(system_events_descriptor("fixture/events"));
        caps
    }

    fn power_inhibitors(&self) -> Result<Vec<s2_spec::PowerInhibitor>, S2Error> {
        Ok(vec![s2_spec::PowerInhibitor::new("sleep", "delay", "network", "fixture")])
    }

    fn power_history(&self) -> Result<Vec<s2_spec::PowerEvent>, S2Error> {
        Ok(vec![s2_spec::PowerEvent::new("boot", "2001-01-01T00:00:00Z", "recorded", "fixture")])
    }

    fn power_telemetry(&self) -> Result<Vec<s2_spec::PowerTelemetry>, S2Error> {
        Ok(vec![s2_spec::PowerTelemetry {
            source: Some("external".into()),
            battery_present: Some(false),
            backend: "fixture".into(),
            ..Default::default()
        }])
    }

    fn diagnostics(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Ok(vec![s2_spec::DiagnosticReading::reading("sensors", "cpu", "temperature", 42.0, "°C", "fixture")])
    }

    fn power_status(&self) -> Result<PowerStatus, S2Error> {
        Ok(PowerStatus {
            reboot_required: true,
            reboot_reasons: vec!["Pending fixture kernel update (6.12 -> 6.13)".into()],
            supports_suspend: true,
            wol_nics: vec![WolNicInfo {
                interface: "eth0".into(),
                mac: "aa:bb:cc:dd:ee:01".into(),
                ipv4_broadcast: Some("192.168.1.255".into()),
                wol_capable: Some(true),
                wol_enabled: Some(true),
                detail: Some("Wake-on: g (MagicPacket)".into()),
            }],
            pending_action: None,
        })
    }

    fn power_action(
        &self,
        action: &str,
        delay_secs: u64,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let native = match action {
            "reboot" => format!("fixture-reboot --delay={delay_secs}s"),
            "shutdown" => format!("fixture-shutdown --delay={delay_secs}s"),
            "suspend" => "fixture-suspend".into(),
            "cancel" => "fixture-cancel".into(),
            other => {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: format!("system.power.{other}"),
                    host: "node-zero".into(),
                    reason: format!("unknown power action `{other}`"),
                    siblings: Vec::new(),
                });
            }
        };
        Ok(NamespaceReceipt {
            namespace: format!("system.power.{action}"),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/power".into(),
            elevation_required: matches!(action, "reboot" | "shutdown" | "cancel"),
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({ "action": action, "delay_secs": delay_secs })),
            message: if dry_run {
                format!("[dry-run] Would execute `{action}` (delay={delay_secs}s) on `node-zero`.")
            } else {
                format!("Scheduled `{action}` (delay={delay_secs}s) on `node-zero`.")
            },
            native_action: Some(native),
            inspect_cmd: Some("s2 get power".into()),
        })
    }

    fn session_overview(&self) -> Result<SessionOverview, S2Error> {
        Ok(SessionOverview {
            active_count: 1,
            primary_user: Some("alice".into()),
            uptime_secs: Some(3_720),
            started_at_ms: Some(1_700_000_000_000),
            locked: Some(false),
            lock_supported: true,
            sessions: vec![SessionEntry {
                id: "1".into(),
                user: "alice".into(),
                session_type: "desktop".into(),
                seat: Some("seat0".into()),
                tty: Some("tty2".into()),
                state: "active".into(),
                uptime_secs: 3_720,
                started_at_ms: Some(1_700_000_000_000),
                locked: Some(false),
                remote: false,
            }],
        })
    }

    fn session_lock(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/session".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: Some(serde_json::json!(false)),
            current: Some(serde_json::json!(true)),
            message: if dry_run {
                "[dry-run] Would lock active desktop session for `alice`.".into()
            } else {
                "Locked active desktop session for `alice`.".into()
            },
            native_action: Some("fixture-lock-session".into()),
            inspect_cmd: Some("s2 get session".into()),
        })
    }

    fn substrate_supervisor(&self) -> (String, bool) {
        ("fixture-supervisor (s2)".into(), true)
    }

    fn substrate_restart(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/substrate".into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({ "supervisor": "fixture-supervisor (s2)" })),
            message: if dry_run {
                "[dry-run] Would restart S² substrate via `fixture-supervisor (s2)`.".into()
            } else {
                "Scheduled S² substrate restart via `fixture-supervisor (s2)`.".into()
            },
            native_action: Some("fixture-supervisor restart s2".into()),
            inspect_cmd: Some("s2 get substrate".into()),
        })
    }

    fn package_managers(&self) -> Result<Vec<PackageManagerInfo>, S2Error> {
        Ok(vec![PackageManagerInfo {
            name: "apt".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some("Fixture imperative package manager".into()),
        }])
    }

    fn package_suggestions(&self) -> Result<Vec<s2_spec::PackageSuggestion>, S2Error> {
        Ok(vec![s2_spec::PackageSuggestion {
            id: "preview-jpeg".into(),
            name: "libjpeg-turbo-progs".into(),
            manager: "apt".into(),
            category: "media".into(),
            capability: "system.display.capture".into(),
            benefit: "accelerate".into(),
            helper: "cjpeg".into(),
            reason: "The fixture has a display but no fast JPEG encoder.".into(),
            installable: true,
        }])
    }

    fn namespace_packages(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Ok(vec![
            PackageRecord {
                id: "apt:openssl".into(),
                name: "openssl".into(),
                version: "3.0.13-1ubuntu3.4".into(),
                available_version: Some("3.0.13-1ubuntu3.5".into()),
                manager: "apt".into(),
                arch: "amd64".into(),
                summary: "Secure Sockets Layer toolkit".into(),
                update_available: true,
                security: true,
                origin: "system".into(),
            },
            PackageRecord {
                id: "apt:ripgrep".into(),
                name: "ripgrep".into(),
                version: "14.1.0-1".into(),
                available_version: None,
                manager: "apt".into(),
                arch: "amd64".into(),
                summary: "Recursively searches directories for a regex pattern".into(),
                update_available: false,
                security: false,
                origin: "explicit".into(),
            },
        ])
    }

    fn namespace_package_updates(&self) -> Result<Vec<PackageRecord>, S2Error> {
        Ok(self
            .namespace_packages()?
            .into_iter()
            .filter(|p| p.update_available)
            .collect())
    }

    fn package_action(
        &self,
        action: &str,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let pkg_arg = match action {
            "install" | "remove" => {
                let raw = args.first().map(String::as_str).unwrap_or("");
                Some(validate_package_name(raw).map_err(|message| S2Error::Parse {
                    message,
                    hint: format!("Example: `s2 run packages.{action} ripgrep --dry-run`."),
                })?)
            }
            "refresh" | "upgrade" => None,
            other => {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: format!("system.packages.{other}"),
                    host: "node-zero".into(),
                    reason: format!("unknown package action `{other}`"),
                    siblings: Vec::new(),
                });
            }
        };
        let native = match (action, pkg_arg.as_deref()) {
            ("refresh", _) => "apt-get update".into(),
            ("upgrade", _) => "apt-get -y upgrade".into(),
            ("install", Some(p)) => format!("apt-get -y install {p}"),
            ("remove", Some(p)) => format!("apt-get -y remove {p}"),
            _ => unreachable!(),
        };
        Ok(NamespaceReceipt {
            namespace: format!("system.packages.{action}"),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/packages".into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({ "action": action, "package": pkg_arg })),
            message: if dry_run {
                format!("[dry-run] Would execute `{native}` on `node-zero`.")
            } else {
                format!("Executed `{native}` on `node-zero`.")
            },
            native_action: Some(native),
            inspect_cmd: Some("s2 packages.updates".into()),
        })
    }

    fn system_update_status(&self) -> Result<SystemUpdateStatus, S2Error> {
        Ok(SystemUpdateStatus {
            auto_update_enabled: Some(true),
            auto_update_schedule: Some("apt-daily-upgrade.timer (daily)".into()),
            state: "idle".into(),
            last_run_at_ms: Some(1_700_000_000_000),
            last_outcome: "ok".into(),
            tracks: vec!["os".into(), "packages".into(), "firmware".into()],
            pending_software_count: 1,
            pending_security_count: 1,
            pending_firmware_count: 0,
            firmware_updates: Vec::new(),
            reboot_required: true,
            supports_run: true,
            detail: Some("Fixture update orchestrator ready".into()),
            active_job: None,
        })
    }

    fn system_update_check(&self, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.update.check".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "applied".into()
            },
            backend: "fixture/update".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({
                "pending_software_count": 1,
                "pending_security_count": 1,
                "pending_firmware_count": 0
            })),
            message: if dry_run {
                "[dry-run] Would check software and firmware update feeds on `node-zero`.".into()
            } else {
                "Checked software and firmware update feeds: 1 software (1 security), 0 firmware pending."
                    .into()
            },
            native_action: Some("apt-get update && fwupdmgr get-updates --json".into()),
            inspect_cmd: Some("s2 get update".into()),
        })
    }

    fn system_update_run(
        &self,
        scope: UpdateScope,
        auto_reboot: bool,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        Ok(NamespaceReceipt {
            namespace: "system.update.run".into(),
            verb: "run".into(),
            dry_run,
            outcome: if dry_run {
                "planned_dry_run".into()
            } else {
                "started".into()
            },
            backend: "fixture/update".into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({
                "job_id": "upd-fixture-1",
                "scope": scope.as_str(),
                "auto_reboot": auto_reboot,
                "state": if dry_run { "idle" } else { "applying" }
            })),
            message: if dry_run {
                format!(
                    "[dry-run] Would start async system update (scope={}, reboot={}) on `node-zero`.",
                    scope.as_str(),
                    if auto_reboot { "if_needed" } else { "never" }
                )
            } else {
                format!(
                    "Started async system update job `upd-fixture-1` (scope={}); follow with `s2 watch update`.",
                    scope.as_str()
                )
            },
            native_action: Some(format!("fixture-update --scope={}", scope.as_str())),
            inspect_cmd: Some("s2 watch update".into()),
        })
    }

    fn namespace_console_vts(&self) -> Result<Vec<ConsoleVtRecord>, S2Error> {
        Ok(vec![
            ConsoleVtRecord {
                id: "tty1".into(),
                index: 1,
                active: true,
                cols: 80,
                rows: 25,
                cursor_x: 17,
                cursor_y: 4,
                unicode: true,
                readable: true,
                device_path: "/dev/vcsa1".into(),
            },
            ConsoleVtRecord {
                id: "tty2".into(),
                index: 2,
                active: false,
                cols: 80,
                rows: 25,
                cursor_x: 0,
                cursor_y: 1,
                unicode: true,
                readable: true,
                device_path: "/dev/vcsa2".into(),
            },
        ])
    }

    fn namespace_console_screen(&self, vt_key: Option<&str>) -> Result<ConsoleScreen, S2Error> {
        let target = vt_key.map(|k| k.trim().to_ascii_lowercase());
        match target.as_deref() {
            None | Some("tty1") | Some("1") => Ok(ConsoleScreen {
                id: "tty1".into(),
                index: 1,
                active: true,
                cols: 80,
                rows: 25,
                cursor_x: 17,
                cursor_y: 4,
                unicode: true,
                has_color: true,
                lines: vec![
                    "┌────────────────────────────────────────────────────────────┐".into(),
                    "│  node-zero • S² Semantic Substrate Console (tty1)          │".into(),
                    "└────────────────────────────────────────────────────────────┘".into(),
                    "[ OK ] Started s2d.service — Semantic Substrate Daemon.".into(),
                    "node-zero login: ".into(),
                ],
                ansi_lines: vec![
                    "\x1b[96;40m┌────────────────────────────────────────────────────────────┐\x1b[0m".into(),
                    "\x1b[96;40m│\x1b[0m  node-zero • S² Semantic Substrate Console (tty1)          \x1b[96;40m│\x1b[0m".into(),
                    "\x1b[96;40m└────────────────────────────────────────────────────────────┘\x1b[0m".into(),
                    "[\x1b[92;40m OK \x1b[0m] Started s2d.service — Semantic Substrate Daemon.".into(),
                    "\x1b[97;40mnode-zero login: \x1b[0m".into(),
                ],
                observed_at_ms: now_epoch_ms(),
            }),
            Some("tty2") | Some("2") => Ok(ConsoleScreen {
                id: "tty2".into(),
                index: 2,
                active: false,
                cols: 80,
                rows: 25,
                cursor_x: 0,
                cursor_y: 1,
                unicode: true,
                has_color: false,
                lines: vec![
                    "node-zero tty2 — idle getty".into(),
                    String::new(),
                ],
                ansi_lines: Vec::new(),
                observed_at_ms: now_epoch_ms(),
            }),
            Some(_) => Err(S2Error::NotFound {
                domain: "system.console.vts".into(),
                id: vt_key.unwrap_or("").to_owned(),
            }),
        }
    }

    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        Ok(vec![
            DisplayMonitorRecord {
                id: "mon-1".into(),
                native_id: "\\\\.\\DISPLAY1".into(),
                name: "Dell U2723QE (Primary)".into(),
                width: 1920,
                height: 1080,
                x: 0,
                y: 0,
                refresh_hz: 144,
                scale: 1.0,
                primary: true,
            },
            DisplayMonitorRecord {
                id: "mon-2".into(),
                native_id: "\\\\.\\DISPLAY2".into(),
                name: "LG UltraGear 27GP850".into(),
                width: 2560,
                height: 1440,
                x: 1920,
                y: 0,
                refresh_hz: 60,
                scale: 1.25,
                primary: false,
            },
        ])
    }

    #[cfg(feature = "media")]
    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        let monitors = self.namespace_display_monitors()?;
        let mon = if let Some(key) = monitor_key {
            monitors
                .into_iter()
                .find(|m| m.id.eq_ignore_ascii_case(key))
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.display.monitors".into(),
                    id: key.to_owned(),
                })?
        } else {
            monitors
                .into_iter()
                .find(|m| m.primary)
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.display.monitors".into(),
                    id: "primary".into(),
                })?
        };

        let (w, h) = if let Some(target_w) = opts.width {
            let valid_w = DisplayCaptureOptions::validate_width(target_w).map_err(|message| {
                S2Error::Parse {
                    message,
                    hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
                }
            })?;
            let dst_h = ((u64::from(valid_w) * u64::from(mon.height) + u64::from(mon.width) / 2)
                / u64::from(mon.width))
            .max(1) as u32;
            (valid_w, dst_h)
        } else {
            (640, 360)
        };

        let frame_idx = FIXTURE_DISPLAY_FRAME.fetch_add(1, Ordering::Relaxed);
        let shift = ((frame_idx.wrapping_mul(29)) % 256) as u32;
        let mon_seed: u32 = if mon.id == "mon-2" { 96 } else { 24 };

        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        let w_denom = w.max(1);
        let h_denom = h.max(1);
        for y in 0..h {
            for x in 0..w {
                let checker = (((x + shift) / 16) + ((y + shift / 2) / 16)).is_multiple_of(2);
                let r = (((x * 255) / w_denom + shift) % 256) as u8;
                let g = (((y * 255) / h_denom + if checker { 64 } else { 0 }) % 256) as u8;
                let b = ((mon_seed + shift * 2 + if checker { 32 } else { 0 }) % 256) as u8;
                rgb.push(r);
                rgb.push(g);
                rgb.push(b);
            }
        }

        Ok(RawDisplayImage {
            monitor_id: mon.id,
            width: w,
            height: h,
            native_width: mon.width,
            native_height: mon.height,
            rgb,
        })
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        Ok(vec![
            AudioDeviceRecord {
                id: "speakers-realtek".into(),
                native_id: "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}".into(),
                name: "Speakers (Realtek USB Audio)".into(),
                direction: AudioDirection::Playback,
                is_default: true,
                connected: true,
                volume: 0.72,
                muted: false,
                channels: 2,
                layout: "stereo".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "hdmi-display".into(),
                native_id: "{0.0.0.00000000}.{22222222-2222-2222-2222-222222222222}".into(),
                name: "AMD High Definition Audio Device (HDMI)".into(),
                direction: AudioDirection::Playback,
                is_default: false,
                connected: true,
                volume: 0.50,
                muted: false,
                channels: 6,
                layout: "5.1".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "stereo-mix".into(),
                native_id: "{0.0.0.00000000}.{33333333-3333-3333-3333-333333333333}".into(),
                name: "Stereo Mix (Realtek Virtual)".into(),
                direction: AudioDirection::Playback,
                is_default: false,
                connected: true,
                volume: 0.65,
                muted: false,
                channels: 2,
                layout: "stereo".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "usb-mic-shure".into(),
                native_id: "{0.0.1.00000000}.{44444444-4444-4444-4444-444444444444}".into(),
                name: "Shure MV7 USB Microphone".into(),
                direction: AudioDirection::Recording,
                is_default: true,
                connected: true,
                volume: 0.85,
                muted: false,
                channels: 1,
                layout: "mono".into(),
                sample_rate_hz: 48_000,
            },
            AudioDeviceRecord {
                id: "webcam-mic".into(),
                native_id: "{0.0.1.00000000}.{55555555-5555-5555-5555-555555555555}".into(),
                name: "Logitech Brio Microphone".into(),
                direction: AudioDirection::Recording,
                is_default: false,
                connected: false,
                volume: 0.60,
                muted: true,
                channels: 2,
                layout: "stereo".into(),
                sample_rate_hz: 48_000,
            },
        ])
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        Ok(vec![
            ClipboardMimeEntry {
                mime: "text/plain;charset=utf-8".into(),
                kind: "text".into(),
                bytes: 39,
            },
            ClipboardMimeEntry {
                mime: "text/html".into(),
                kind: "text".into(),
                bytes: 72,
            },
            ClipboardMimeEntry {
                mime: "image/png".into(),
                kind: "image".into(),
                bytes: 4096,
            },
        ])
    }

    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        // Slash-keyed collection items: `system.audio.devices[.playback|.recording]/<key>[.<member>]`
        if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
            && matches!(
                col.as_str(),
                "system.audio.devices"
                    | "system.audio.devices.playback"
                    | "system.audio.devices.recording"
            )
        {
            let devices = self.namespace_audio_devices()?;
            let dev = devices
                .into_iter()
                .find(|d| {
                    let dir_ok = match col.as_str() {
                        "system.audio.devices.playback" => d.direction == AudioDirection::Playback,
                        "system.audio.devices.recording" => {
                            d.direction == AudioDirection::Recording
                        }
                        _ => true,
                    };
                    dir_ok && d.id.eq_ignore_ascii_case(item_key)
                })
                .ok_or_else(|| S2Error::NotFound {
                    domain: col.clone(),
                    id: item_key.clone(),
                })?;

            return match path.member.as_deref() {
                None => {
                    let mut entries = BTreeMap::new();
                    entries.insert("id".into(), serde_json::json!(dev.id));
                    entries.insert("native_id".into(), serde_json::json!(dev.native_id));
                    entries.insert("name".into(), serde_json::json!(dev.name));
                    entries.insert("direction".into(), serde_json::json!(dev.direction));
                    entries.insert("is_default".into(), serde_json::json!(dev.is_default));
                    entries.insert("connected".into(), serde_json::json!(dev.connected));
                    entries.insert("volume".into(), serde_json::json!(dev.volume));
                    entries.insert("muted".into(), serde_json::json!(dev.muted));
                    Ok(NamespaceReadReport {
                        namespace: path.canonical.clone(),
                        kind: NamespaceKind::Subtree,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Public,
                        backend: "fixture/wasapi".into(),
                        value: NamespaceValue::Subtree { entries },
                    })
                }
                Some("volume") => Ok(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/wasapi".into(),
                    value: NamespaceValue::Float { value: dev.volume },
                }),
                Some("muted") => Ok(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/wasapi".into(),
                    value: NamespaceValue::Bool { value: dev.muted },
                }),
                Some(other) => Err(S2Error::CapabilityUnavailable {
                    namespace: path.canonical.clone(),
                    host: "node-zero".into(),
                    reason: format!(
                        "audio device item `{item_key}` does not expose property `{other}` (supported: volume, muted)"
                    ),
                    siblings: Vec::new(),
                }),
            };
        }

        // Slash-keyed virtual consoles: `system.console/<vt_key>`
        if path.collection.as_deref() == Some("system.console")
            && path.member.is_none()
            && let Some(vt_key) = path.item_key.as_deref()
        {
            let screen = self.namespace_console_screen(Some(vt_key))?;
            return Ok(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Secret,
                backend: "fixture/vcsa+vcsu".into(),
                value: NamespaceValue::ConsoleScreen(screen),
            });
        }

        match path.canonical.as_str() {
            "system.name" => {
                let current_name = self
                    .host_facts()
                    .map(|f| f.hostname)
                    .unwrap_or_else(|_| "node-zero".into());
                Ok(NamespaceReadReport {
                    namespace: "system.name".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Rw,
                    sensitivity: NamespaceSensitivity::Privileged,
                    backend: "fixture/hostname".into(),
                    value: NamespaceValue::String {
                        value: current_name,
                    },
                })
            }
            "system.console" => {
                let screen = self.namespace_console_screen(None)?;
                Ok(NamespaceReadReport {
                    namespace: "system.console".into(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Secret,
                    backend: "fixture/vcsa+vcsu".into(),
                    value: NamespaceValue::ConsoleScreen(screen),
                })
            }
            "system.audio" => {
                let mut entries = BTreeMap::new();
                entries.insert("volume".into(), serde_json::json!(0.72));
                entries.insert("muted".into(), serde_json::json!(false));
                entries.insert(
                    "device.playback".into(),
                    serde_json::json!("speakers-realtek"),
                );
                entries.insert(
                    "device.recording".into(),
                    serde_json::json!("usb-mic-shure"),
                );
                entries.insert("devices_count".into(), serde_json::json!(5));
                Ok(NamespaceReadReport {
                    namespace: "system.audio".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/wasapi".into(),
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.audio.volume" => Ok(NamespaceReadReport {
                namespace: "system.audio.volume".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::Float { value: 0.72 },
            }),
            "system.audio.muted" => Ok(NamespaceReadReport {
                namespace: "system.audio.muted".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::Bool { value: false },
            }),
            "system.audio.device.playback" => Ok(NamespaceReadReport {
                namespace: "system.audio.device.playback".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::String {
                    value: "speakers-realtek".into(),
                },
            }),
            "system.audio.device.recording" => Ok(NamespaceReadReport {
                namespace: "system.audio.device.recording".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/wasapi".into(),
                value: NamespaceValue::String {
                    value: "usb-mic-shure".into(),
                },
            }),
            "system.appearance" => {
                let mut entries = BTreeMap::new();
                entries.insert("theme".into(), serde_json::json!("dark"));
                entries.insert(
                    "background.image".into(),
                    serde_json::json!({"value": "C:\\Users\\leo\\Pictures\\wallpaper.jpg", "fit": "cover"}),
                );
                entries.insert("background.color".into(), serde_json::json!("#1e1e2e"));
                entries.insert("foreground.color".into(), serde_json::json!("#cdd6f4"));
                Ok(NamespaceReadReport {
                    namespace: "system.appearance".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
                    backend: "fixture/win32-dwm".into(),
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.appearance.theme" => Ok(NamespaceReadReport {
                namespace: "system.appearance.theme".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::String {
                    value: "dark".into(),
                },
            }),
            "system.appearance.background.image" => Ok(NamespaceReadReport {
                namespace: "system.appearance.background.image".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::Path {
                    value: "C:\\Users\\leo\\Pictures\\wallpaper.jpg".into(),
                    fit: Some("cover".into()),
                },
            }),
            "system.appearance.background.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.background.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::Color {
                    value: "#1e1e2e".into(),
                },
            }),
            "system.appearance.foreground.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.foreground.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend: "fixture/win32-dwm".into(),
                value: NamespaceValue::Color {
                    value: "#cdd6f4".into(),
                },
            }),
            "system.clock" => {
                let mut entries = BTreeMap::new();
                entries.insert("utc".into(), serde_json::json!("2026-04-17T12:00:00Z"));
                entries.insert(
                    "local".into(),
                    serde_json::json!("2026-04-17T08:00:00-04:00"),
                );
                entries.insert("timezone".into(), serde_json::json!("America/New_York"));
                entries.insert("ntp.synced".into(), serde_json::json!(true));
                entries.insert("ntp.server".into(), serde_json::json!("time.windows.com"));
                Ok(NamespaceReadReport {
                    namespace: "system.clock".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend: "fixture/win32-w32time".into(),
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.clock.utc" => Ok(NamespaceReadReport {
                namespace: "system.clock.utc".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::DateTime {
                    value: "2026-04-17T12:00:00Z".into(),
                },
            }),
            "system.clock.local" => Ok(NamespaceReadReport {
                namespace: "system.clock.local".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::DateTime {
                    value: "2026-04-17T08:00:00-04:00".into(),
                },
            }),
            "system.clock.timezone" => Ok(NamespaceReadReport {
                namespace: "system.clock.timezone".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Privileged,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::String {
                    value: "America/New_York".into(),
                },
            }),
            "system.clock.ntp.synced" => Ok(NamespaceReadReport {
                namespace: "system.clock.ntp.synced".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::Bool { value: true },
            }),
            "system.clock.ntp.server" => Ok(NamespaceReadReport {
                namespace: "system.clock.ntp.server".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend: "fixture/win32-w32time".into(),
                value: NamespaceValue::String {
                    value: "time.windows.com".into(),
                },
            }),
            "system.clipboard" => {
                let requested = mime_hint.unwrap_or("text/plain;charset=utf-8");
                let low = requested.trim().to_ascii_lowercase();
                if low == "image/png" {
                    let raw_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
                    Ok(NamespaceReadReport {
                        namespace: "system.clipboard".into(),
                        kind: NamespaceKind::Property,
                        access: NamespaceAccess::Rw,
                        sensitivity: NamespaceSensitivity::Secret,
                        backend: "fixture/win32-clipboard".into(),
                        value: NamespaceValue::Blob {
                            mime: "image/png".into(),
                            bytes: 4096,
                            text: None,
                            preview: "<image/png, 4096 bytes>".into(),
                            raw_bytes,
                        },
                    })
                } else if low == "text/html" {
                    let html = "<p><strong>S2 Semantic Substrate</strong> fixture clipboard payload</p>";
                    Ok(NamespaceReadReport {
                        namespace: "system.clipboard".into(),
                        kind: NamespaceKind::Property,
                        access: NamespaceAccess::Rw,
                        sensitivity: NamespaceSensitivity::Secret,
                        backend: "fixture/win32-clipboard".into(),
                        value: NamespaceValue::Blob {
                            mime: "text/html".into(),
                            bytes: html.len() as u64,
                            text: Some(html.into()),
                            preview: html.into(),
                            raw_bytes: html.as_bytes().to_vec(),
                        },
                    })
                } else if low == "text/plain" || low == "text/plain;charset=utf-8" {
                    let text = "S2 Semantic Substrate clipboard fixture";
                    Ok(NamespaceReadReport {
                        namespace: "system.clipboard".into(),
                        kind: NamespaceKind::Property,
                        access: NamespaceAccess::Rw,
                        sensitivity: NamespaceSensitivity::Secret,
                        backend: "fixture/win32-clipboard".into(),
                        value: NamespaceValue::Blob {
                            mime: "text/plain;charset=utf-8".into(),
                            bytes: text.len() as u64,
                            text: Some(text.into()),
                            preview: text.into(),
                            raw_bytes: text.as_bytes().to_vec(),
                        },
                    })
                } else {
                    Err(S2Error::NotFound {
                        domain: "system.clipboard.mime".into(),
                        id: requested.to_owned(),
                    })
                }
            }
            "system.clipboard.mime" => Ok(NamespaceReadReport {
                namespace: "system.clipboard.mime".into(),
                kind: NamespaceKind::Collection,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Secret,
                backend: "fixture/win32-clipboard".into(),
                value: NamespaceValue::MimeList {
                    entries: self.namespace_clipboard_mimes()?,
                },
            }),
            other => Err(S2Error::CapabilityUnavailable {
                namespace: other.to_owned(),
                host: "node-zero".into(),
                reason: format!("capability `{other}` is not available on this host"),
                siblings: Vec::new(),
            }),
        }
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let outcome = if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        };

        // Slash-keyed audio device item property mutations
        if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
            && matches!(
                col.as_str(),
                "system.audio.devices"
                    | "system.audio.devices.playback"
                    | "system.audio.devices.recording"
            )
        {
            let devices = self.namespace_audio_devices()?;
            let dev = devices
                .into_iter()
                .find(|d| {
                    let dir_ok = match col.as_str() {
                        "system.audio.devices.playback" => d.direction == AudioDirection::Playback,
                        "system.audio.devices.recording" => {
                            d.direction == AudioDirection::Recording
                        }
                        _ => true,
                    };
                    dir_ok && d.id.eq_ignore_ascii_case(item_key)
                })
                .ok_or_else(|| S2Error::NotFound {
                    domain: col.clone(),
                    id: item_key.clone(),
                })?;

            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: format!("missing value for `set {}`", path.canonical),
                hint: format!("Example: `s2 set {} 0.5`", path.canonical),
            })?;

            return match path.member.as_deref() {
                Some("volume") => {
                    let level = parse_unit_float(&path.canonical, raw_val)?;
                    Ok(NamespaceReceipt {
                        namespace: path.canonical.clone(),
                        verb: "set".into(),
                        dry_run,
                        outcome: outcome.into(),
                        backend: "fixture/wasapi".into(),
                        elevation_required: false,
                        elapsed_ms: 1,
                        previous: Some(serde_json::json!(dev.volume)),
                        current: Some(serde_json::json!(level)),
                        message: format!(
                            "{} volume for `{}` ({}) -> {:.2}",
                            if dry_run { "Dry-run plan: would set" } else { "Set" },
                            dev.id,
                            dev.name,
                            level
                        ),
                        native_action: Some(format!(
                            "IAudioEndpointVolume::SetMasterVolumeLevelScalar({}, {:.2})",
                            dev.native_id, level
                        )),
                        inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                    })
                }
                Some("muted") => {
                    let muted = parse_bool_token(&path.canonical, raw_val)?;
                    Ok(NamespaceReceipt {
                        namespace: path.canonical.clone(),
                        verb: "set".into(),
                        dry_run,
                        outcome: outcome.into(),
                        backend: "fixture/wasapi".into(),
                        elevation_required: false,
                        elapsed_ms: 1,
                        previous: Some(serde_json::json!(dev.muted)),
                        current: Some(serde_json::json!(muted)),
                        message: format!(
                            "{} mute state for `{}` ({}) -> {muted}",
                            if dry_run { "Dry-run plan: would set" } else { "Set" },
                            dev.id,
                            dev.name
                        ),
                        native_action: Some(format!(
                            "IAudioEndpointVolume::SetMute({}, {muted})",
                            dev.native_id
                        )),
                        inspect_cmd: Some(format!("s2 get {}", path.canonical)),
                    })
                }
                _ => Err(S2Error::CapabilityUnavailable {
                    namespace: path.canonical.clone(),
                    host: "node-zero".into(),
                    reason: "only `.volume` and `.muted` are writable on audio device items".into(),
                    siblings: Vec::new(),
                }),
            };
        }

        match path.canonical.as_str() {
            "system.name" => {
                if args.is_empty() {
                    return Err(S2Error::Parse {
                        message: "missing hostname value for `system.name`".into(),
                        hint: "Example: `s2 set system.name node-01 --dry-run`".into(),
                    });
                }
                if args.len() > 1 {
                    return Err(S2Error::Query {
                        domain: "system.name".into(),
                        message: format!(
                            "invalid hostname `{}`: expected a single RFC-1123 label without whitespace",
                            args.join(" ")
                        ),
                        hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`).".into(),
                    });
                }
                let target = validate_hostname(&args[0]).map_err(|msg| S2Error::Query {
                    domain: "system.name".into(),
                    message: msg,
                    hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`).".into(),
                })?;
                let current_name = self
                    .host_facts()
                    .map(|f| f.hostname)
                    .unwrap_or_else(|_| "node-zero".into());
                let is_noop = current_name == target;
                let final_outcome = if dry_run {
                    "planned_dry_run"
                } else if is_noop {
                    "no_op"
                } else {
                    "applied"
                };
                let message = if dry_run && is_noop {
                    format!(
                        "Dry-run plan: host is already named `{target}`; no change required (mDNS/Koi identity unchanged)"
                    )
                } else if dry_run {
                    format!(
                        "Dry-run plan: would rename host `{current_name}` -> `{target}` (requires elevation; restart S² daemon / Koi to re-register mDNS & mesh identity)"
                    )
                } else if is_noop {
                    format!("Host is already named `{target}`; no change required.")
                } else {
                    format!(
                        "Renamed host `{current_name}` -> `{target}` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
                    )
                };
                Ok(NamespaceReceipt {
                    namespace: "system.name".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: final_outcome.into(),
                    backend: "fixture/hostname".into(),
                    elevation_required: true,
                    elapsed_ms: if dry_run { 0 } else { 1 },
                    previous: Some(serde_json::json!(current_name)),
                    current: Some(serde_json::json!(target)),
                    message,
                    native_action: Some(format!(
                        "SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"{target}\")"
                    )),
                    inspect_cmd: Some("s2 get system.name".into()),
                })
            }
            "system.audio.volume" => {
                let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing float level for `system.audio.volume`".into(),
                    hint: "Example: `s2 set audio.volume 0.5`".into(),
                })?;
                let level = parse_unit_float("system.audio.volume", raw_val)?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.volume".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!(0.72)),
                    current: Some(serde_json::json!(level)),
                    message: format!(
                        "{} master audio volume -> {:.2}",
                        if dry_run { "Dry-run plan: would set" } else { "Set" },
                        level
                    ),
                    native_action: Some(format!(
                        "IAudioEndpointVolume::SetMasterVolumeLevelScalar(default, {level:.2})"
                    )),
                    inspect_cmd: Some("s2 get system.audio.volume".into()),
                })
            }
            "system.audio.muted" => {
                let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing boolean for `system.audio.muted`".into(),
                    hint: "Example: `s2 set audio.muted true`".into(),
                })?;
                let muted = parse_bool_token("system.audio.muted", raw_val)?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.muted".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!(false)),
                    current: Some(serde_json::json!(muted)),
                    message: format!(
                        "{} master audio mute -> {muted}",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("IAudioEndpointVolume::SetMute(default, {muted})")),
                    inspect_cmd: Some("s2 get system.audio.muted".into()),
                })
            }
            "system.audio.device.playback" => {
                let target = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing playback device id".into(),
                    hint: "List IDs with `s2 audio.devices.playback select id,name`.".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.device.playback".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("speakers-realtek")),
                    current: Some(serde_json::json!(target)),
                    message: format!(
                        "{} default playback device -> `{target}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("IPolicyConfig::SetDefaultEndpoint({target}, eConsole)")),
                    inspect_cmd: Some("s2 get system.audio.device.playback".into()),
                })
            }
            "system.audio.device.recording" => {
                let target = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing recording device id".into(),
                    hint: "List IDs with `s2 audio.devices.recording select id,name`.".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.audio.device.recording".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/wasapi".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("usb-mic-shure")),
                    current: Some(serde_json::json!(target)),
                    message: format!(
                        "{} default recording device -> `{target}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("IPolicyConfig::SetDefaultEndpoint({target}, eCommunications)")),
                    inspect_cmd: Some("s2 get system.audio.device.recording".into()),
                })
            }
            "system.appearance.theme" => {
                let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing theme value for `system.appearance.theme`".into(),
                    hint: "Valid values: `dark` | `light`.".into(),
                })?;
                let theme = raw_val.trim().to_ascii_lowercase();
                if !matches!(theme.as_str(), "dark" | "light") {
                    return Err(S2Error::Query {
                        domain: "system.appearance.theme".into(),
                        message: format!("invalid theme `{raw_val}`"),
                        hint: "Valid values for `system.appearance.theme`: dark | light".into(),
                    });
                }
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.theme".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("dark")),
                    current: Some(serde_json::json!(theme)),
                    message: format!(
                        "{} desktop theme -> `{theme}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("HKCU\\...\\Personalize AppsUseLightTheme={}", if theme == "light" { 1 } else { 0 })),
                    inspect_cmd: Some("s2 get system.appearance.theme".into()),
                })
            }
            "system.appearance.background.image" => {
                let img_path = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing image path for `system.appearance.background.image`".into(),
                    hint: "Example: `s2 set appearance.background.image wallpaper.jpg cover`".into(),
                })?;
                let fit = args
                    .get(1)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_else(|| "cover".to_owned());
                if !matches!(
                    fit.as_str(),
                    "cover" | "contain" | "fill" | "tile" | "center" | "span"
                ) {
                    return Err(S2Error::Query {
                        domain: "system.appearance.background.image".into(),
                        message: format!("invalid wallpaper fit mode `{fit}`"),
                        hint: "Valid fit values: cover | contain | fill | tile | center | span"
                            .into(),
                    });
                }
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.background.image".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 2,
                    previous: Some(serde_json::json!({
                        "value": "C:\\Users\\leo\\Pictures\\wallpaper.jpg",
                        "fit": "cover"
                    })),
                    current: Some(serde_json::json!({
                        "value": img_path,
                        "fit": fit
                    })),
                    message: format!(
                        "{} wallpaper image -> `{img_path}` (fit={fit})",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!(
                        "SystemParametersInfoW(SPI_SETDESKWALLPAPER, `{img_path}`, fit={fit})"
                    )),
                    inspect_cmd: Some("s2 get system.appearance.background.image".into()),
                })
            }
            "system.appearance.background.color" => {
                let raw_color = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing color value for `system.appearance.background.color`".into(),
                    hint: "Example: `s2 set appearance.background.color 1e1e2e`".into(),
                })?;
                let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
                    domain: "system.appearance.background.color".into(),
                    message: msg,
                    hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`slate`).".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.background.color".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("#1e1e2e")),
                    current: Some(serde_json::json!(hex)),
                    message: format!(
                        "{} desktop background color -> `{hex}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("SetSysColors(COLOR_DESKTOP, {hex})")),
                    inspect_cmd: Some("s2 get system.appearance.background.color".into()),
                })
            }
            "system.appearance.foreground.color" => {
                let raw_color = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing color value for `system.appearance.foreground.color`".into(),
                    hint: "Example: `s2 set appearance.foreground.color ffffff`".into(),
                })?;
                let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
                    domain: "system.appearance.foreground.color".into(),
                    message: msg,
                    hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`white`).".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.appearance.foreground.color".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-dwm".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("#cdd6f4")),
                    current: Some(serde_json::json!(hex)),
                    message: format!(
                        "{} desktop foreground color -> `{hex}`",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("DWM AccentColor={hex}")),
                    inspect_cmd: Some("s2 get system.appearance.foreground.color".into()),
                })
            }
            "system.clock.timezone" => {
                let tz = args.first().ok_or_else(|| S2Error::Parse {
                    message: "missing timezone value for `system.clock.timezone`".into(),
                    hint: "Example: `s2 set clock.timezone UTC --dry-run`".into(),
                })?;
                Ok(NamespaceReceipt {
                    namespace: "system.clock.timezone".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-w32time".into(),
                    elevation_required: true,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!("America/New_York")),
                    current: Some(serde_json::json!(tz)),
                    message: format!(
                        "{} host timezone -> `{tz}` (requires elevation)",
                        if dry_run { "Dry-run plan: would set" } else { "Set" }
                    ),
                    native_action: Some(format!("SetDynamicTimeZoneInformation({tz})")),
                    inspect_cmd: Some("s2 get system.clock.timezone".into()),
                })
            }
            "system.clipboard" => {
                let (mime, byte_len, preview) = if let Some((m, data)) = blob {
                    let text_preview = std::str::from_utf8(data)
                        .ok()
                        .filter(|_| m.starts_with("text/") || m.contains("json"))
                        .map(|s| s.chars().take(64).collect::<String>())
                        .unwrap_or_else(|| format!("<{m}, {} bytes>", data.len()));
                    (m.to_owned(), data.len() as u64, text_preview)
                } else {
                    let payload = args.first().ok_or_else(|| S2Error::Parse {
                        message: "missing value or blob payload for `system.clipboard`".into(),
                        hint: "Example: `s2 set clipboard \"hello\" [text/plain]`".into(),
                    })?;
                    let m = args
                        .get(1)
                        .cloned()
                        .unwrap_or_else(|| "text/plain;charset=utf-8".into());
                    (m, payload.len() as u64, payload.chars().take(64).collect())
                };
                Ok(NamespaceReceipt {
                    namespace: "system.clipboard".into(),
                    verb: "set".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-clipboard".into(),
                    elevation_required: false,
                    elapsed_ms: 1,
                    previous: Some(serde_json::json!({
                        "mime": "text/plain;charset=utf-8",
                        "bytes": 39
                    })),
                    current: Some(serde_json::json!({
                        "mime": mime,
                        "bytes": byte_len,
                        "preview": preview
                    })),
                    message: format!(
                        "{} clipboard payload ({mime}, {byte_len} bytes)",
                        if dry_run { "Dry-run plan: would write" } else { "Wrote" }
                    ),
                    native_action: Some(format!("SetClipboardData({mime}, {byte_len} bytes)")),
                    inspect_cmd: Some("s2 clipboard.mime".into()),
                })
            }
            "system.clock.utc"
            | "system.clock.local"
            | "system.clock.ntp.synced"
            | "system.clock.ntp.server"
            | "system.clipboard.mime" => Err(S2Error::Query {
                domain: path.canonical.clone(),
                message: format!("capability `{}` is read-only (`access=ro`)", path.canonical),
                hint: format!("Read it with `s2 get {}`.", path.canonical),
            }),
            other => Err(S2Error::CapabilityUnavailable {
                namespace: other.to_owned(),
                host: "node-zero".into(),
                reason: format!("capability `{other}` is not writable on this host"),
                siblings: Vec::new(),
            }),
        }
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let outcome = if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        };
        match path.canonical.as_str() {
            "system.clock.sync" => {
                let server = args
                    .first()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("time.windows.com");
                Ok(NamespaceReceipt {
                    namespace: "system.clock.sync".into(),
                    verb: "run".into(),
                    dry_run,
                    outcome: outcome.into(),
                    backend: "fixture/win32-w32time".into(),
                    elevation_required: true,
                    elapsed_ms: if dry_run { 0 } else { 12 },
                    previous: Some(serde_json::json!({
                        "ntp.synced": true,
                        "ntp.server": "time.windows.com"
                    })),
                    current: Some(serde_json::json!({
                        "ntp.synced": true,
                        "ntp.server": server
                    })),
                    message: format!(
                        "{} NTP clock sync against `{server}` (requires elevation)",
                        if dry_run {
                            "Dry-run plan: would trigger"
                        } else {
                            "Triggered"
                        }
                    ),
                    native_action: Some(format!(
                        "w32tm /config /manualpeerlist:{server} /update && w32tm /resync /force"
                    )),
                    inspect_cmd: Some("s2 get system.clock".into()),
                })
            }
            "system.clipboard.clear" => Ok(NamespaceReceipt {
                namespace: "system.clipboard.clear".into(),
                verb: "run".into(),
                dry_run,
                outcome: outcome.into(),
                backend: "fixture/win32-clipboard".into(),
                elevation_required: false,
                elapsed_ms: 1,
                previous: Some(serde_json::json!({"formats": 3})),
                current: Some(serde_json::json!({"formats": 0})),
                message: format!(
                    "{} all clipboard formats",
                    if dry_run {
                        "Dry-run plan: would clear"
                    } else {
                        "Cleared"
                    }
                ),
                native_action: Some("OpenClipboard + EmptyClipboard + CloseClipboard".into()),
                inspect_cmd: Some("s2 clipboard.mime".into()),
            }),
            other => {
                if self
                    .namespace_capabilities()
                    .iter()
                    .any(|d| d.namespace.eq_ignore_ascii_case(other))
                {
                    Err(S2Error::Query {
                        domain: other.to_owned(),
                        message: format!("capability `{other}` is not an executable action (`access=exec`)"),
                        hint: format!("Inspect it with `s2 describe {other}`."),
                    })
                } else {
                    Err(S2Error::CapabilityUnavailable {
                        namespace: other.to_owned(),
                        host: "node-zero".into(),
                        reason: format!("action `{other}` is not available on this host"),
                        siblings: Vec::new(),
                    })
                }
            }
        }
    }

    #[cfg(feature = "media")]
    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        let devices = self.namespace_audio_devices()?;
        let matched = if let Some(key) = device_key {
            devices
                .into_iter()
                .find(|d| d.direction == direction && d.id.eq_ignore_ascii_case(key))
                .ok_or_else(|| S2Error::NotFound {
                    domain: match direction {
                        AudioDirection::Playback => "system.audio.devices.playback".into(),
                        AudioDirection::Recording => "system.audio.devices.recording".into(),
                    },
                    id: key.to_owned(),
                })?
        } else {
            devices
                .into_iter()
                .find(|d| d.direction == direction && d.is_default)
                .ok_or_else(|| S2Error::NotFound {
                    domain: "system.audio.devices".into(),
                    id: direction.as_str().to_owned(),
                })?
        };

        let sample_rate_hz = 48_000_u32;
        let native_channels = 2_u8;
        let device_id = matched.id;
        let info = AudioCaptureInfo {
            device_id: device_id.clone(),
            sample_rate_hz,
            native_channels,
        };

        let handle = std::thread::Builder::new()
            .name(format!("s2-fixture-audio-{device_id}"))
            .spawn(move || {
                let frames_per_chunk = 512usize;
                let sr = f64::from(sample_rate_hz);
                let mut sample_index: u64 = 0;

                while !stop.load(Ordering::Relaxed) {
                    let mut samples = Vec::with_capacity(frames_per_chunk * usize::from(native_channels));
                    for _ in 0..frames_per_chunk {
                        let t = (sample_index as f64) / sr;
                        // Periodic bass kick pulse every 0.40s (150 BPM) with sharp exponential decay
                        let beat_phase = t % 0.40;
                        let kick_env = if beat_phase < 0.08 {
                            (-beat_phase * 28.0).exp()
                        } else {
                            0.0
                        };
                        let bass = (0.55 * kick_env)
                            * ((2.0 * std::f64::consts::PI * 95.0 * t).sin()
                                + 0.4 * (2.0 * std::f64::consts::PI * 140.0 * t).sin());
                        let mid_l = 0.22 * (2.0 * std::f64::consts::PI * 660.0 * t).sin();
                        let mid_r = 0.16 * (2.0 * std::f64::consts::PI * 990.0 * t).sin();
                        let treble_l = 0.10 * (2.0 * std::f64::consts::PI * 4_500.0 * t).sin();
                        let treble_r = 0.18 * (2.0 * std::f64::consts::PI * 7_600.0 * t).sin();

                        let l = (bass + mid_l + treble_l).clamp(-1.0, 1.0) as f32;
                        let r = (bass + mid_r + treble_r).clamp(-1.0, 1.0) as f32;
                        samples.push(l);
                        samples.push(r);
                        sample_index = sample_index.wrapping_add(1);
                    }

                    let chunk = Arc::new(RawAudioChunk {
                        device_id: device_id.clone(),
                        sample_rate_hz,
                        native_channels,
                        samples,
                    });
                    if tx.send(chunk).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn fixture audio thread: {e}")))?;

        Ok((info, handle))
    }
}

fn parse_unit_float(ns: &str, raw: &str) -> Result<f64, S2Error> {
    let val: f64 = raw.trim().parse().map_err(|_| S2Error::Query {
        domain: ns.to_owned(),
        message: format!("invalid float `{raw}` for `{ns}`"),
        hint: "Expected a normalized float between 0.0 and 1.0 (e.g. `0.5`).".into(),
    })?;
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(S2Error::Query {
            domain: ns.to_owned(),
            message: format!("value `{raw}` out of range for `{ns}`"),
            hint: "Expected a float in `0.0..=1.0` (e.g. `0.0`, `0.5`, `1.0`).".into(),
        });
    }
    Ok(val)
}

fn parse_bool_token(ns: &str, raw: &str) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(S2Error::Query {
            domain: ns.to_owned(),
            message: format!("invalid boolean `{raw}` for `{ns}`"),
            hint: "Expected `true` or `false`.".into(),
        }),
    }
}
