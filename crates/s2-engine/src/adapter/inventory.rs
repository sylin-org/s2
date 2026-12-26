use super::*;

pub fn assemble_this_rollup(adapter: &dyn SystemAdapter) -> Result<ThisRollup, S2Error> {
    let bundle = collect_host_audit(adapter)?;
    let processes = adapter.processes().unwrap_or_default();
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

    let storage_total_mb: u64 = storage.iter().map(|s| s.total_mb).sum();
    let storage_avail_mb: u64 = storage.iter().map(|s| s.available_mb).sum();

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
        .filter(|s| s.state == SocketState::listen && s.exposure == s2_spec::ExposureScope::wildcard)
        .count();

    let mut top_anomalies = doctor.findings;
    top_anomalies.truncate(5);

    Ok(ThisRollup {
        target: "this".into(),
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
        storage_total_gb: ((storage_total_mb as f64) / 1024.0 * 10.0).round() / 10.0,
        storage_available_gb: ((storage_avail_mb as f64) / 1024.0 * 10.0).round() / 10.0,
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
    let ns_low = desc.namespace.to_ascii_lowercase();
    let id_low = item.id.to_ascii_lowercase();
    let title_low = item.title.to_ascii_lowercase();
    let unlocks_low = item.unlocks.to_ascii_lowercase();

    let is_console_item = id_low == "priv-tty-console"
        || id_low.contains("tty")
        || id_low.contains("console")
        || title_low.contains("console")
        || title_low.contains("vcsa")
        || unlocks_low.contains("system.console");
    let is_clipboard_item = id_low.contains("clipboard") || title_low.contains("clipboard");
    let is_audio_item = id_low.starts_with("audio")
        || id_low.contains("audio")
        || id_low.contains("pipewire")
        || id_low.contains("pulse")
        || id_low.contains("oss")
        || title_low.contains("audio")
        || title_low.contains("pipewire")
        || title_low.contains("pulseaudio")
        || unlocks_low.contains("audio")
        || unlocks_low.contains("aac");
    let is_display_media_item = (id_low.starts_with("media")
        || id_low.contains("ffmpeg")
        || id_low.contains("display")
        || id_low.contains("screen")
        || id_low.contains("desktop")
        || item.category == SetupCategory::media_desktop)
        && !is_clipboard_item
        && !is_console_item
        && !(id_low.starts_with("audio")
            || id_low.contains("pipewire")
            || id_low.contains("pulse")
            || id_low.contains("oss"));
    let is_priv_item = (item.category == SetupCategory::privileges
        || id_low.starts_with("priv")
        || id_low.contains("sudo")
        || id_low.contains("doas")
        || id_low.contains("polkit")
        || id_low.contains("elevation")
        || id_low.contains("uac"))
        && !is_console_item;

    if ns_low.starts_with("system.console") && is_console_item {
        return true;
    }
    if ns_low.starts_with("system.clipboard") && is_clipboard_item {
        return true;
    }
    if ns_low.starts_with("system.audio") && is_audio_item {
        return true;
    }
    if ns_low.starts_with("system.display") && is_display_media_item {
        return true;
    }
    if desc.elevation_required && is_priv_item {
        return true;
    }
    false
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
/// read-only clamp, read-only `setup --check` prerequisites (never auto-applying setup), and
/// backend hardware/session cues so `describe`, `capabilities`, `setup --check`, and `MachineCard`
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

        #[cfg(not(feature = "media"))]
        if matches!(desc.namespace.as_str(),
            "system.display.capture" | "system.display.preview" | "system.audio.playback.spectrum" | "system.audio.recording.spectrum" | "system.audio.playback.samples" | "system.audio.recording.samples")
        {
            desc.availability.implemented = false;
            desc.availability.unavailable_reason = Some("Requires the media feature".into());
        }

        // 2. Backend hardware / session / implementation cues already present on the descriptor.
        let backend_low = desc.backend.to_ascii_lowercase();
        if backend_low.contains("unsupported") {
            desc.availability.implemented = false;
            if desc.availability.unavailable_reason.is_none() {
                desc.availability.unavailable_reason = Some(format!(
                    "capability `{}` is unsupported by backend `{}`",
                    desc.namespace, desc.backend
                ));
            }
        }
        // A missing backend or login session says nothing about physical presence.
        if ["none","absent","headless","unavailable"].iter().any(|word|
            backend_low.split(|c:char| !c.is_ascii_alphanumeric()).any(|part|part==*word)) {
            desc.availability.session_available = Some(false);
            if desc.availability.unavailable_reason.is_none() {
                desc.availability.unavailable_reason = Some(format!(
                    "interactive session is unavailable for `{}` (backend `{}`)",
                    desc.namespace, desc.backend
                ));
            }
        }

        // 3. Policy evaluation for the descriptor's primary verb (Stream / Run / Read).
        let primary_verb = if desc.kind == NamespaceKind::Stream {
            PolicyVerb::Stream
        } else if desc.access == NamespaceAccess::Exec {
            PolicyVerb::Run
        } else {
            PolicyVerb::Read
        };
        let mut policy_denial_reason = None;
        if let Err(denial) = policy.check(&desc.namespace, primary_verb, caller_ring, read_only) {
            desc.availability.caller_permitted = false;
            policy_denial_reason = Some(denial.message);
        } else if desc.access == NamespaceAccess::Rw
            && let Err(denial) = policy.check(&desc.namespace, PolicyVerb::Read, caller_ring, read_only)
        {
            desc.availability.caller_permitted = false;
            policy_denial_reason = Some(denial.message);
        }

        // 4. Link applicable non-satisfied read-only setup item ID (never auto-applying setup).
        if desc.availability.setup_item_id.is_none() {
            desc.availability.setup_item_id = find_applicable_setup_item_id(desc, setup);
        }

        // 5. Recompute status from the four orthogonal axes and align unavailable_reason.
        desc.availability.recompute_status();
        let setup_status = setup.and_then(|report| {
            let id = desc.availability.setup_item_id.as_ref()?;
            report.items.iter().find(|item| &item.id == id).map(|item| item.status)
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
/// read-only `setup --check` prerequisites so advertised `caps` never contradict `capabilities`.
pub fn assemble_machine_card_with_policy(
    adapter: &dyn SystemAdapter,
    mode: CardMode,
    port: u64,
    policy: &CapabilityPolicy,
) -> Result<MachineCard, S2Error> {
    let HostAuditBundle {
        info,
        facts,
        memory,
        storage,
        devices,
        doctor,
        ..
    } = collect_host_audit(adapter)?;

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
    let init = infer_init_system(&info, &facts.os_family);
    let mut cap_entries: Vec<String> = Vec::new();
    let mut cap_seen: BTreeSet<String> = BTreeSet::new();
    for c in &info.capabilities {
        let trimmed = c.trim();
        if !trimmed.is_empty() && cap_seen.insert(trimmed.to_owned()) {
            cap_entries.push(trimmed.to_owned());
        }
    }

    let setup = adapter.setup_check().ok();
    let reconciled = reconcile_namespace_descriptors(
        adapter.namespace_capabilities(),
        policy,
        setup.as_ref(),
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
    let anomalies = doctor.anomaly_count as u64;
    let health = doctor.health;
    let coverage = doctor.coverage.state;

    Ok(MachineCard {
        id: facts.hostname,
        address: "127.0.0.1".to_owned(),
        port,
        os: facts.os_family,
        distro: facts.os_version,
        arch: facts.arch,
        init,
        mode,
        cpu_brand: facts.cpu_brand,
        cpu_cores: u64::from(facts.physical_cores),
        cpu_threads: u64::from(facts.logical_cpus),
        dram_mb,
        gpu,
        vram_mb,
        storage_gb,
        storage_buses,
        caps: cap_entries,
        health,
        anomalies,
        coverage,
        trust: CardTrust::Local,
        https_url: String::new(),
    })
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
        facts,
        memory,
        sockets,
        services,
        doctor,
        ..
    } = collect_host_audit(adapter)?;
    let processes = adapter.processes().unwrap_or_default();

    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);

    let dram_used_mb = memory
        .iter()
        .find(|m| m.medium == MemoryMedium::dram)
        .map_or(0, |m| m.used_mb);
    let vram_used_mb: u64 = memory
        .iter()
        .filter(|m| m.medium == MemoryMedium::vram)
        .map(|m| m.used_mb)
        .sum();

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

    let services_map: BTreeMap<String, String> = services
        .into_iter()
        .map(|s| (s.id, format!("{:?}", s.status)))
        .collect();

    let process_names: BTreeMap<u64, String> = processes
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();

    let anomaly_set: BTreeSet<String> = doctor
        .findings
        .into_iter()
        .map(|f| format!("{}:{}:{}", f.domain, f.code, f.entity_id))
        .collect();
    let anomaly_keys: Vec<String> = anomaly_set.into_iter().collect();

    Ok(HostSnapshot {
        timestamp_ms,
        hostname: facts.hostname,
        dram_used_mb,
        vram_used_mb,
        sockets: sockets_list,
        services: services_map,
        process_names,
        anomaly_keys,
    })
}
