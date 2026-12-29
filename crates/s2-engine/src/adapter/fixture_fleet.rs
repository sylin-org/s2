use super::*;

/// Deterministic 3-node LAN fixture fleet provider for Gear-1 mDNS `lan cards` and Gear-2 `fleet/<target>` tests.
pub struct FixtureFleetProvider;

impl FixtureFleetProvider {
    fn peer_engine(peer: &MachineCard) -> crate::S2Engine {
        crate::S2Engine::isolated(Arc::new(PeerFixtureAdapter { card: peer.clone() }))
            .for_caller(TrustRing::Mesh, true)
    }

    pub fn sample_cards() -> Vec<MachineCard> {
        vec![
            MachineCard {
                id: "workstation-01".into(),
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
                storage_gb: 2_048,
                storage_buses: vec!["nvme".into(), "sata".into()],
                caps: vec![
                    "dxgi_vram".into(),
                    "win32_scm".into(),
                    "nt_process_info".into(),
                ],
                health: CardHealth::Ok,
                anomalies: 0,
                coverage: CoverageState::Available,
                trust: CardTrust::Verified,
                https_url: "https://s2.workstation-01.internal".into(),
            },
            MachineCard {
                id: "test-01".into(),
                address: "192.168.1.20".into(),
                port: 7722,
                os: "linux".into(),
                distro: "CachyOS".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "AMD Ryzen 7 7800X3D".into(),
                cpu_cores: 8,
                cpu_threads: 16,
                dram_mb: 32_768,
                gpu: "NVIDIA GeForce RTX 4060".into(),
                vram_mb: 8_192,
                storage_gb: 1_024,
                storage_buses: vec!["nvme".into()],
                caps: vec![
                    "procfs".into(),
                    "sysfs_pci_usb".into(),
                    "drm_vram".into(),
                    "nvidia_vram".into(),
                    "systemd".into(),
                ],
                health: CardHealth::Attention,
                anomalies: 1,
                coverage: CoverageState::Available,
                trust: CardTrust::Verified,
                https_url: "https://s2.test-01.internal".into(),
            },
            MachineCard {
                id: "node-small".into(),
                address: "192.168.1.30".into(),
                port: 7722,
                os: "linux".into(),
                distro: "Debian GNU/Linux 13".into(),
                arch: "x86_64".into(),
                init: "systemd".into(),
                mode: CardMode::Ro,
                cpu_brand: "Intel Pentium Silver J5005".into(),
                cpu_cores: 4,
                cpu_threads: 4,
                dram_mb: 7_769,
                gpu: "none".into(),
                vram_mb: 0,
                storage_gb: 256,
                storage_buses: vec!["sata".into()],
                caps: vec!["procfs".into(), "sysfs_pci_usb".into(), "systemd".into()],
                health: CardHealth::Ok,
                anomalies: 0,
                coverage: CoverageState::Available,
                trust: CardTrust::Ambient,
                https_url: String::new(),
            },
        ]
    }
}

struct PeerFixtureAdapter {
    card: MachineCard,
}

impl HostAdapter for PeerFixtureAdapter {
    fn host_name(&self) -> Result<NamespaceReadReport, S2Error> {
        Ok(NamespaceReadReport {
            namespace: "system.host.name".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Privileged,
            backend: format!("fixture-peer/{}/hostname", self.card.os),
            value: NamespaceValue::String {
                value: self.card.id.clone(),
            },
        })
    }
    fn rename_host(
        &self,
        name: &crate::intent::HostName,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let mut receipt = FixtureAdapter.rename_host(name, dry_run)?;
        receipt.backend = format!("fixture-peer/{}", self.card.os);
        receipt.previous = Some(serde_json::json!(self.card.id));
        Ok(receipt)
    }

    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: format!("fixture-peer/{}", self.card.os),
            os_family: self.card.os.clone(),
            arch: self.card.arch.clone(),
            caller_user: "s2".into(),
            elevation: ElevationLevel::standard,
            capabilities: self.card.caps.clone(),
        }
    }

    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        Ok(HostFacts {
            hostname: self.card.id.clone(),
            os_family: self.card.os.clone(),
            os_version: self.card.distro.clone(),
            kernel_build: "fixture".into(),
            arch: self.card.arch.clone(),
            cpu_brand: self.card.cpu_brand.clone(),
            physical_cores: self.card.cpu_cores as u32,
            logical_cpus: self.card.cpu_threads as u32,
            cpu_usage_ratio: 0.12,
            uptime_secs: 43_200,
        })
    }
}

impl ComputeAdapter for PeerFixtureAdapter {
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        let dram_used = self.card.dram_mb / 3;
        let mut pools = vec![MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "dram-system".into(),
            name: "System Physical DRAM".into(),
            medium: MemoryMedium::dram,
            adapter: "system".into(),
            total_mb: self.card.dram_mb,
            used_mb: dram_used,
            available_mb: self.card.dram_mb.saturating_sub(dram_used),
        })];
        if self.card.vram_mb > 0 {
            let vram_used = self.card.vram_mb / 4;
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: "vram-gpu-0".into(),
                name: format!("{} Dedicated VRAM", self.card.gpu),
                medium: MemoryMedium::vram,
                adapter: self.card.gpu.clone(),
                total_mb: self.card.vram_mb,
                used_mb: vram_used,
                available_mb: self.card.vram_mb.saturating_sub(vram_used),
            }));
        }
        Ok(pools)
    }
}

impl StorageAdapter for PeerFixtureAdapter {
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        let total_mb = self.card.storage_gb * 1024;
        let bus = if self.card.storage_buses.iter().any(|bus| bus == "nvme") {
            BusFamily::nvme
        } else {
            BusFamily::sata
        };
        Ok(vec![StorageVolume::from_atom(RawStorageVolumeAtom {
            id: if self.card.os == "windows" {
                "c".into()
            } else {
                "root".into()
            },
            mount: if self.card.os == "windows" {
                "C:\\".into()
            } else {
                "/".into()
            },
            label: "System".into(),
            filesystem: if self.card.os == "windows" {
                "NTFS".into()
            } else {
                "ext4".into()
            },
            bus,
            removable: false,
            readonly: false,
            total_mb,
            available_mb: total_mb / 2,
        })])
    }
}

impl DeviceAdapter for PeerFixtureAdapter {
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        let mut devs = Vec::new();
        let mut exports = Vec::new();
        if self.card.gpu != "none" {
            devs.push(DeviceRecord::from_atom(RawDeviceAtom {
                id: "gpu-0".into(),
                parent_id: None,
                name: self.card.gpu.clone(),
                class: DeviceClass::gpu,
                vendor: self
                    .card
                    .gpu
                    .split_whitespace()
                    .next()
                    .unwrap_or("GPU")
                    .to_owned(),
                bus_family: BusFamily::pci,
                port_form: PortForm::card_edge,
                present_driver: true,
                problem_code: 0,
                speed_mbps: Some(32_000),
                max_mbps: Some(32_000),
                link_detail: Some("PCIe Gen4 x16".into()),
                vram_mb: (self.card.vram_mb > 0).then_some(self.card.vram_mb),
                driver_service: None,
                driver_version: None,
                driver_date: None,
                export_target: (self.card.vram_mb > 0).then(|| "memory/vram-gpu-0".into()),
                native_instance_id: "PCI\\GPU0".into(),
            }));
            if self.card.vram_mb > 0 {
                exports.push(DeviceExport {
                    id: "exp-0".into(),
                    device_id: "gpu-0".into(),
                    domain: "system.compute.memory.inventory".into(),
                    target_id: "vram-gpu-0".into(),
                });
            }
        }
        Ok((devs, exports))
    }
}

impl RuntimeAdapter for PeerFixtureAdapter {
    fn service_operation(
        &self,
        row: &ServiceRecord,
        verb: ServiceVerb,
    ) -> Result<ServiceOperation, S2Error> {
        FixtureAdapter.service_operation(row, verb)
    }

    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        let mut rows = vec![ServiceRecord::from_atom(RawServiceAtom {
            id: "s2d".into(),
            display_name: "S2 Agent".into(),
            description: "System Substrate daemon".into(),
            status: ServiceStatus::up,
            start_mode: ServiceStartMode::auto,
            service_kind: ServiceKind::own_process,
            pid: Some(1000),
            can_stop: true,
            exit_code: 0,
            exit_code_meaning: String::new(),
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: 0,
            dependents_running: 0,
            working_set_mb: 16,
            listening_ports: 1,
            exposure: ServiceExposure::lan,
            binary_path: "s2".into(),
            account: "s2".into(),
            caller_elevated: false,
        })];
        if self.card.anomalies > 0 {
            rows.push(ServiceRecord::from_atom(RawServiceAtom {
                id: "backupd".into(),
                display_name: "Backup Daemon".into(),
                description: "Scheduled backup runner".into(),
                status: ServiceStatus::down,
                start_mode: ServiceStartMode::auto,
                service_kind: ServiceKind::own_process,
                pid: None,
                can_stop: false,
                exit_code: 1,
                exit_code_meaning: "Generic error (exit status 1)".into(),
                trigger_started: false,
                recovery_action: ServiceRecoveryAction::restart,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 0,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: "/usr/bin/backupd".into(),
                account: "root".into(),
                caller_elevated: false,
            }));
        }
        if let Some(k) = point_key {
            rows.retain(|r| r.id.eq_ignore_ascii_case(k));
        }
        Ok(rows)
    }

    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        Ok(vec![ProcessRecord::from_atom(RawProcessAtom {
            pid: 1000,
            parent_pid: 1,
            name: "s2".into(),
            working_set_mb: 16,
            private_mb: 12,
            threads: 4,
            exe_path: "/usr/bin/s2".into(),
            host_total_dram_mb: self.card.dram_mb,
        })])
    }
}

impl NetworkAdapter for PeerFixtureAdapter {
    fn wol_nics(&self) -> Result<Vec<s2_spec::WolNicInfo>, S2Error> {
        FixtureAdapter.wol_nics()
    }

    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        Ok(vec![SocketBinding::from_atom(RawSocketAtom {
            protocol: SocketProto::tcp,
            local_addr: self.card.address.clone(),
            port: self.card.port,
            state: SocketState::listen,
            pid: Some(1000),
            process_name: "s2".into(),
        })])
    }
}

impl PowerAdapter for PeerFixtureAdapter {}

impl PackagesAdapter for PeerFixtureAdapter {}

impl DesktopAdapter for PeerFixtureAdapter {
    fn namespace_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
    ) -> Result<NamespaceReadReport, S2Error> {
        let mut report = FixtureAdapter.namespace_get(path, mime_hint)?;
        report.backend = format!("fixture-peer/{}", self.card.os);
        Ok(report)
    }

    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        FixtureAdapter.namespace_audio_devices()
    }

    fn namespace_clipboard_mimes(&self) -> Result<Vec<ClipboardMimeEntry>, S2Error> {
        FixtureAdapter.namespace_clipboard_mimes()
    }

    fn namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let mut receipt = FixtureAdapter.namespace_set(path, args, blob, dry_run)?;
        receipt.backend = format!("fixture-peer/{}", self.card.os);
        Ok(receipt)
    }

    fn namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let mut receipt = FixtureAdapter.namespace_run(path, args, dry_run)?;
        receipt.backend = format!("fixture-peer/{}", self.card.os);
        Ok(receipt)
    }
}

impl MetaAdapter for PeerFixtureAdapter {
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        Ok(vec![MetricSample::new(
            "cpu.total",
            "compute",
            0.12,
            12.0,
            100.0,
            "%",
            "Peer CPU load",
        )])
    }

    fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
        let mut caps = wave1_namespace_descriptors(
            &format!("fixture-peer/{}/audio", self.card.os),
            &format!("fixture-peer/{}/appearance", self.card.os),
            &format!("fixture-peer/{}/clock", self.card.os),
            &format!("fixture-peer/{}/clipboard", self.card.os),
        );
        caps.push(system_name_descriptor(&format!(
            "fixture-peer/{}/hostname",
            self.card.os
        )));
        caps
    }
}

#[cfg(feature = "media")]
impl crate::adapter::MediaAdapter for PeerFixtureAdapter {
    fn media_host(&self) -> String {
        self.info().adapter_id
    }
}

impl FleetProvider for FixtureFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        Ok(Self::sample_cards())
    }

    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error> {
        if cmd.trim().eq_ignore_ascii_case("card") || cmd.trim().eq_ignore_ascii_case("this card") {
            return Ok(S2Response::Card(peer.clone()));
        }
        Self::peer_engine(peer).execute_str(cmd)
    }

    fn supports_wire_query(&self) -> bool {
        true
    }

    fn remote_wire_query(
        &self,
        peer: &MachineCard,
        req: &ResourceWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        Self::peer_engine(peer)
            .execute_wire_query_with_details(
                req.resource,
                req.wire_query.clone(),
                req.point_key.as_deref(),
                req.details,
            )
            .map_err(|err| (classify_s2_error_for_fleet(&err), err.to_string()))
    }
}
