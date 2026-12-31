use super::*;

pub(crate) fn storage_totals_gb(volumes: &[StorageVolume]) -> (f64, f64) {
    let gb = |mb: u64| (mb as f64 / 1024.0 * 10.0).round() / 10.0;
    (
        gb(volumes.iter().map(|s| s.total_mb).sum()),
        gb(volumes.iter().map(|s| s.available_mb).sum()),
    )
}

pub fn assemble_host_rollup(adapter: &dyn SystemAdapter) -> Result<HostRollup, S2Error> {
    let bundle = collect_host_audit(adapter)?;
    let processes = adapter.processes()?;
    let HostAuditBundle {
        info,
        facts,
        memory,
        storage,
        devices,
        sockets,
        services,
        doctor,
    } = bundle;

    let dram = memory.iter().find(|m| m.medium == MemoryMedium::dram);
    let dram_total_mb = dram.map_or(0, |m| m.total_mb);
    let dram_available_mb = dram.map_or(0, |m| m.available_mb);
    let dram_usage_ratio = dram.map_or(0.0, |m| m.usage_ratio);

    let vram_pools: Vec<&MemoryPool> = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .collect();
    let vram_total_mb: u64 = vram_pools.iter().map(|m| m.total_mb).sum();
    let vram_available_mb: u64 = vram_pools.iter().map(|m| m.available_mb).sum();

    let gpus: Vec<&DeviceRecord> = devices
        .iter()
        .filter(|d| d.class == DeviceClass::gpu)
        .collect();
    let gpu_primary = gpus
        .iter()
        .max_by_key(|g| g.vram_mb.unwrap_or(0))
        .map(|g| g.name.clone());

    let (storage_total_gb, storage_available_gb) = storage_totals_gb(&storage);

    let services_up = services
        .iter()
        .filter(|s| s.status == ServiceStatus::up)
        .count();
    let listening_sockets = sockets
        .iter()
        .filter(|s| s.state == SocketState::listen)
        .count();
    let wildcard_sockets = sockets
        .iter()
        .filter(|s| {
            s.state == SocketState::listen && s.exposure == s2_spec::ExposureScope::wildcard
        })
        .count();

    let mut top_anomalies = doctor.findings;
    top_anomalies.truncate(5);

    Ok(HostRollup {
        hostname: facts.hostname,
        os_family: facts.os_family,
        os_version: facts.os_version,
        kernel_build: facts.kernel_build,
        arch: facts.arch,
        cpu_brand: facts.cpu_brand,
        physical_cores: facts.physical_cores,
        logical_cpus: facts.logical_cpus,
        cpu_usage_ratio: facts.cpu_usage_ratio,
        uptime_secs: facts.uptime_secs,
        caller_user: info.caller_user,
        elevation: info.elevation,
        capabilities: info.capabilities,
        dram_total_mb,
        dram_available_mb,
        dram_usage_ratio,
        gpu_count: gpus.len(),
        gpu_primary,
        vram_total_mb,
        vram_available_mb,
        storage_volumes: storage.len(),
        storage_total_gb,
        storage_available_gb,
        services_up,
        services_total: services.len(),
        processes_total: processes.len(),
        listening_sockets,
        wildcard_sockets,
        health: doctor.health,
        coverage: doctor.coverage,
        anomaly_count: doctor.anomaly_count,
        top_anomalies,
    })
}

pub(super) fn infer_init_system(info: &AdapterInfo, os_family: &str) -> String {
    if info.capabilities.iter().any(|c| c == "win32_scm") {
        "scm".to_owned()
    } else if info.capabilities.iter().any(|c| c == "systemd") {
        "systemd".to_owned()
    } else if info.capabilities.iter().any(|c| c == "openrc") {
        "openrc".to_owned()
    } else if info.capabilities.iter().any(|c| c == "runit") {
        "runit".to_owned()
    } else if info.capabilities.iter().any(|c| c == "shepherd") {
        "shepherd".to_owned()
    } else if info.capabilities.iter().any(|c| c == "s6") {
        "s6".to_owned()
    } else if info.capabilities.iter().any(|c| c == "rc_d") {
        "rc.d".to_owned()
    } else if os_family.eq_ignore_ascii_case("windows") {
        "scm".to_owned()
    } else {
        "unknown".to_owned()
    }
}

fn setup_item_priority(status: SetupItemStatus) -> u8 {
    match status {
        SetupItemStatus::action_needed => 0,
        SetupItemStatus::manual_declarative => 1,
        SetupItemStatus::optional => 2,
        SetupItemStatus::satisfied => 3,
    }
}

fn setup_item_matches_descriptor(desc: &NamespaceDescriptor, item: &SetupCheckItem) -> bool {
    if item.status == SetupItemStatus::satisfied {
        return false;
    }
    s2_spec::Catalog::lookup(&desc.namespace)
        .is_some_and(|n| n.provider.setup_items.contains(&item.id.as_str()))
}

fn find_applicable_setup_item_id(
    desc: &NamespaceDescriptor,
    setup: Option<&SetupReport>,
) -> Option<String> {
    let report = setup?;
    report
        .items
        .iter()
        .filter(|item| setup_item_matches_descriptor(desc, item))
        .min_by_key(|item| setup_item_priority(item.status))
        .map(|item| item.id.clone())
}

/// Reconciles adapter [`NamespaceDescriptor`]s against active capability policy, caller trust ring,
/// read-only clamp, read-only `setup plan` prerequisites (never auto-applying setup), and
/// backend hardware/session cues so `describe`, `capabilities`, `setup plan`, and `MachineCard`
/// present one consistent truth.
pub fn reconcile_namespace_descriptors(
    mut descriptors: Vec<NamespaceDescriptor>,
    policy: &CapabilityPolicy,
    setup: Option<&SetupReport>,
    caller_ring: TrustRing,
    read_only: bool,
) -> Vec<NamespaceDescriptor> {
    for desc in &mut descriptors {
        // 1. Recompute exposure summary under active policy + read_only clamp.
        desc.exposure = policy.effective_exposure_summary(
            &desc.namespace,
            desc.access,
            desc.kind == NamespaceKind::Stream,
            read_only,
        );

        if let Some(feature) =
            s2_spec::Catalog::lookup(&desc.namespace).and_then(|n| n.provider.required_feature)
            && !matches!(feature,"media" if cfg!(feature="media"))
        {
            desc.availability.implemented = false;
            desc.availability.unavailable_reason = Some(format!("Requires the {feature} feature"));
        }

        // Derive support from declarations and explicit provider facts.
        // Display names have no authority over hardware or session state.
        let primary = if desc.kind == NamespaceKind::Stream {
            PolicyVerb::Stream
        } else if desc.access == NamespaceAccess::Exec {
            PolicyVerb::Run
        } else {
            PolicyVerb::Read
        };
        let facts = &mut desc.availability;
        let declared = s2_spec::Catalog::lookup(&desc.namespace)
            .map(|n| n.verbs)
            .unwrap_or(std::slice::from_ref(&primary));
        facts.supported_verbs = declared
            .iter()
            .copied()
            .filter(|verb| {
                facts.implemented
                    && match verb {
                        PolicyVerb::Write => desc.access == NamespaceAccess::Rw,
                        PolicyVerb::Run => desc.access == NamespaceAccess::Exec,
                        PolicyVerb::Read | PolicyVerb::Stream => {
                            desc.access != NamespaceAccess::Exec
                        }
                    }
            })
            .collect();
        let mut policy_denial_reason = None;
        facts.permitted_verbs.clear();
        for verb in &facts.supported_verbs {
            match policy.check(&desc.namespace, *verb, caller_ring, read_only) {
                Ok(())
                    if facts.caller_permitted
                        && facts.hardware_present != Some(false)
                        && facts.session_available != Some(false) =>
                {
                    facts.permitted_verbs.push(*verb)
                }
                Err(denial) if *verb == primary => policy_denial_reason = Some(denial.message),
                _ => {}
            }
        }
        facts.caller_permitted &= policy_denial_reason.is_none();

        // 4. Link applicable non-satisfied read-only setup item ID (never auto-applying setup).
        if desc.availability.setup_item_id.is_none() {
            desc.availability.setup_item_id = find_applicable_setup_item_id(desc, setup);
        }

        // 5. Recompute status from the four orthogonal axes and align unavailable_reason.
        desc.availability.recompute_status();
        let setup_status = setup.and_then(|report| {
            let id = desc.availability.setup_item_id.as_ref()?;
            report
                .items
                .iter()
                .find(|item| &item.id == id)
                .map(|item| item.status)
        });
        desc.availability.evidence = Some(crate::evidence::declaration(desc, setup_status));
        match desc.availability.status {
            CapabilityStatus::Available => {
                desc.availability.unavailable_reason = None;
            }
            CapabilityStatus::PermissionDenied => {
                if let Some(msg) = policy_denial_reason {
                    desc.availability.unavailable_reason = Some(msg);
                } else if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "caller in `{}` ring is not permitted to access `{}`",
                        caller_ring.as_str(),
                        desc.namespace
                    ));
                }
            }
            CapabilityStatus::SessionUnavailable => {
                if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "interactive session is unavailable for `{}` (backend `{}`)",
                        desc.namespace, desc.backend
                    ));
                }
            }
            CapabilityStatus::HardwareAbsent => {
                if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "backing hardware for `{}` is absent (backend `{}`)",
                        desc.namespace, desc.backend
                    ));
                }
            }
            CapabilityStatus::Unsupported => {
                if desc.availability.unavailable_reason.is_none() {
                    desc.availability.unavailable_reason = Some(format!(
                        "capability `{}` is unsupported on this host",
                        desc.namespace
                    ));
                }
            }
        }
    }
    descriptors
}

/// Assembles a compact, mDNS-TXT-compatible [`MachineCard`] for the local host using default policy.
pub fn assemble_machine_card(
    adapter: &dyn SystemAdapter,
    mode: CardMode,
    port: u64,
) -> Result<MachineCard, S2Error> {
    let default_policy = CapabilityPolicy::default();
    assemble_machine_card_with_policy(adapter, mode, port, &default_policy)
}

/// Assembles a compact, mDNS-TXT-compatible [`MachineCard`] reconciled against `policy` and
/// read-only `setup plan` prerequisites so advertised `caps` never contradict `capabilities`.
pub fn assemble_machine_card_with_policy(
    adapter: &dyn SystemAdapter,
    mode: CardMode,
    port: u64,
    policy: &CapabilityPolicy,
) -> Result<MachineCard, S2Error> {
    let bundle = collect_host_audit(adapter)?;
    Ok(card_from_audit(adapter, mode, port, policy, &bundle))
}

pub(crate) fn card_from_audit(
    adapter: &dyn SystemAdapter,
    mode: CardMode,
    port: u64,
    policy: &CapabilityPolicy,
    bundle: &HostAuditBundle,
) -> MachineCard {
    MachineProfile::observe(adapter, bundle).project(mode, port, policy)
}

/// Compact source for all card projections. Never retain raw device, socket,
/// process or service inventories, caller grants, or mesh credentials.
pub(crate) struct MachineProfile {
    base: MachineCard,
    descriptors: Vec<NamespaceDescriptor>,
    setup: Option<SetupReport>,
}

impl MachineProfile {
    pub(crate) fn observe(adapter: &dyn SystemAdapter, bundle: &HostAuditBundle) -> Self {
        let HostAuditBundle {
            info,
            facts,
            memory,
            storage,
            devices,
            doctor,
            ..
        } = bundle;

        let dram_mb = memory
            .iter()
            .find(|m| m.medium == MemoryMedium::dram)
            .map_or(0, |m| m.total_mb);
        let vram_mb: u64 = memory
            .iter()
            .filter(|m| m.medium == MemoryMedium::vram)
            .map(|m| m.total_mb)
            .sum();
        let gpu = devices
            .iter()
            .filter(|d| d.class == DeviceClass::gpu)
            .max_by_key(|g| g.vram_mb.unwrap_or(0))
            .map_or_else(|| "none".to_owned(), |g| g.name.clone());

        let storage_total_mb: u64 = storage.iter().map(|s| s.total_mb).sum();
        let storage_gb = ((storage_total_mb as f64) / 1024.0).round() as u64;

        let buses: BTreeSet<String> = storage.iter().map(|s| format!("{:?}", s.bus)).collect();
        let storage_buses = buses.into_iter().collect();
        let init = infer_init_system(info, &facts.os_family);
        let anomalies = doctor.anomaly_count as u64;
        let health = doctor.health;
        let coverage = doctor.coverage.state;

        let base = MachineCard {
            id: facts.hostname.clone(),
            address: "127.0.0.1".to_owned(),
            port: 0,
            os: facts.os_family.clone(),
            distro: facts.os_version.clone(),
            arch: facts.arch.clone(),
            init,
            mode: CardMode::Local,
            cpu_brand: facts.cpu_brand.clone(),
            cpu_cores: u64::from(facts.physical_cores),
            cpu_threads: u64::from(facts.logical_cpus),
            dram_mb,
            gpu,
            vram_mb,
            storage_gb,
            storage_buses,
            caps: info.capabilities.clone(),
            health,
            anomalies,
            coverage,
            trust: CardTrust::Local,
            https_url: String::new(),
        };
        Self {
            base,
            descriptors: adapter.namespace_capabilities(),
            setup: adapter.setup_check().ok(),
        }
    }

    pub(crate) fn set_hostname(&mut self, name: String) {
        self.base.id = name;
    }

    pub(crate) fn project(
        &self,
        mode: CardMode,
        port: u64,
        policy: &CapabilityPolicy,
    ) -> MachineCard {
        let mut cap_entries: Vec<String> = Vec::new();
        let mut cap_seen: BTreeSet<String> = BTreeSet::new();
        for c in &self.base.caps {
            let trimmed = c.trim();
            if !trimmed.is_empty() && cap_seen.insert(trimmed.to_owned()) {
                cap_entries.push(trimmed.to_owned());
            }
        }

        let reconciled = reconcile_namespace_descriptors(
            self.descriptors.clone(),
            policy,
            self.setup.as_ref(),
            TrustRing::Local,
            false,
        );
        let mut ns_roots: BTreeSet<String> = BTreeSet::new();
        for desc in reconciled {
            if desc.availability.status == CapabilityStatus::Available
                && let Ok(parsed) = NamespacePath::parse(&desc.namespace)
                && let Some(root) = parsed.top_level_namespace()
            {
                ns_roots.insert(root);
            }
        }
        for root in ns_roots {
            if cap_seen.insert(root.clone()) {
                cap_entries.push(root);
            }
        }

        MachineCard {
            mode,
            port,
            caps: cap_entries,
            ..self.base.clone()
        }
    }
}

/// Enriches a locally assembled [`MachineCard`] with cryptographic trust and MeshHttps URL
/// when an active Koi horizontal space summary recognizes this host.
pub fn enrich_machine_card_with_koi(card: &mut MachineCard, koi: &KoiSpaceSummary) {
    if !koi.connected {
        return;
    }
    let is_verified = koi.verified_machines.iter().any(|m| {
        m.eq_ignore_ascii_case(&card.id)
            || (!koi.machine_name.is_empty() && m.eq_ignore_ascii_case(&koi.machine_name))
    });
    if is_verified {
        card.trust = CardTrust::Verified;
    }
    if let Some(ref url) = koi.s2_https_url
        && !url.trim().is_empty()
    {
        card.https_url = url.clone();
    }
}

/// Captures a point-in-time [`HostSnapshot`] for drift comparison via `s2 diff <path>`.
pub fn capture_host_snapshot(adapter: &dyn SystemAdapter) -> Result<HostSnapshot, S2Error> {
    let HostAuditBundle {
        info,
        facts,
        memory,
        sockets,
        services,
        doctor,
        ..
    } = collect_host_audit(adapter)?;
    if !doctor.coverage.is_complete() {
        return Err(S2Error::Adapter(format!(
            "Cannot compare an incomplete host snapshot ({})",
            doctor.coverage.state.as_str()
        )));
    }
    let processes = adapter.processes()?;

    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);

    let mut sources = doctor.coverage.sources;
    sources.push(s2_spec::SourceObservation::available(
        s2_spec::ResourcePath::PROCESS_INVENTORY.name(),
        info.adapter_id,
        processes.len(),
        timestamp_ms,
        None,
    ));
    let coverage = s2_spec::ObservationCoverage::from_sources(sources);
    let mut memory_sources = BTreeMap::new();
    let (mut dram_used_mb, mut vram_used_mb) = (0_u64, 0_u64);
    for pool in &memory {
        let used = match pool.medium {
            MemoryMedium::dram => &mut dram_used_mb,
            MemoryMedium::vram => &mut vram_used_mb,
            _ => continue,
        };
        if !pool.available_measured
            || pool.id.is_empty()
            || pool.total_mb == 0
            || memory_sources
                .insert(
                    pool.id.clone(),
                    s2_spec::SnapshotMemorySource {
                        medium: pool.medium,
                        kind: pool.measurement_kind,
                        source: pool.measurement_source.clone(),
                        capacity_mb: pool.total_mb,
                    },
                )
                .is_some()
        {
            return Err(S2Error::Adapter(
                "A snapshot requires distinct, measured memory pools".into(),
            ));
        }
        *used = used
            .checked_add(pool.used_mb)
            .ok_or_else(|| S2Error::Adapter("Snapshot memory total overflow".into()))?;
    }

    let socket_set: BTreeSet<String> = sockets
        .iter()
        .map(|s| {
            format!(
                "{:?} {}:{} ({})",
                s.protocol, s.local_addr, s.port, s.process_name
            )
        })
        .collect();
    let sockets_list: Vec<String> = socket_set.into_iter().collect();

    let service_count = services.len();
    let process_count = processes.len();
    let services_map: BTreeMap<String, String> = services
        .into_iter()
        .map(|s| (s.id, format!("{:?}", s.status)))
        .collect();

    let process_names: BTreeMap<u64, String> =
        processes.into_iter().map(|p| (p.id, p.name)).collect();

    if services_map.len() != service_count || process_names.len() != process_count {
        return Err(S2Error::Adapter(
            "Duplicate process or service identity in snapshot".into(),
        ));
    }
    let anomaly_set: BTreeSet<String> = doctor
        .findings
        .into_iter()
        .map(|f| format!("{}:{}:{}", f.domain, f.code, f.entity_id))
        .collect();
    let anomaly_keys: Vec<String> = anomaly_set.into_iter().collect();

    Ok(HostSnapshot {
        timestamp_ms,
        coverage,
        memory_sources,
        hostname: facts.hostname,
        dram_used_mb,
        vram_used_mb,
        sockets: sockets_list,
        services: services_map,
        process_names,
        anomaly_keys,
    })
}
