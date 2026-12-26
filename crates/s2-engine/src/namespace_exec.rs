#[cfg(feature = "media")]
use crate::{RawDisplayImage, display};
use crate::permits::permit_for_ring;
use crate::query_exec::{finish_permitted_query, finish_typed_wire_query};
use crate::{
    S2Engine, S2Error, S2OutputFormat, S2Response, conditions,
    readiness, reconcile_namespace_descriptors, resources, send_wol_magic_packet,
    suggestions,
};
use linqr::entity::Queryable;
use linqr_wire::WireQuery;
use s2_spec::{
    Archetype, AudioDirection, CanonicalDomain, DisplayCaptureOptions, NamespaceAccess,
    NamespaceCapabilityRow, NamespaceDescriptor, NamespaceKind, NamespacePath, NamespaceReadReport,
    NamespaceReceipt, NamespaceSensitivity, NamespaceValue, TrustRing,
};
use std::collections::BTreeSet;

impl S2Engine {
    pub(super) fn audio_inventory(&self,path:&str)->Result<Vec<s2_spec::AudioDeviceRecord>,S2Error>{
        let mut rows=self.adapter.namespace_audio_devices().map_err(|e|self.enrich_capability_unavailable(e))?;
        match path{
            "system.audio.devices.playback"=>rows.retain(|d|d.direction==AudioDirection::Playback),
            "system.audio.devices.recording"=>rows.retain(|d|d.direction==AudioDirection::Recording),
            _=>{}
        }
        Ok(rows)
    }

    /// Returns all host capability namespace descriptors reconciled against active capability
    /// policy, caller trust ring, read-only clamp, read-only `setup --check` prerequisites,
    /// and adapter hardware/session cues.
    pub fn reconciled_capabilities(
        &self,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Vec<NamespaceDescriptor> {
        let policy = self.policy();
        let setup = self.setup_check(None).ok();
        let mut providers = self.adapter.namespace_capabilities();
        let nodes = resources::descriptors(&providers);
        for node in nodes {
            if let Some(existing) = providers.iter_mut().find(|p| p.namespace == node.namespace) {
                *existing = node;
            } else {
                providers.push(node);
            }
        }
        let mut catalog = reconcile_namespace_descriptors(
            providers,
            &policy,
            setup.as_ref(),
            caller_ring,
            read_only,
        );
        self.observations.decorate(&mut catalog);
        catalog
    }

    /// Returns a single reconciled [`NamespaceDescriptor`] for `path`, if registered on this host.
    pub fn reconciled_capability_descriptor(
        &self,
        path: &NamespacePath,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Option<NamespaceDescriptor> {
        let lookup_key = s2_spec::manifest::resolve(path).map(|n| n.path)
            .unwrap_or_else(|| path.collection.as_deref().unwrap_or(&path.canonical));
        self.reconciled_capabilities(caller_ring, read_only)
            .into_iter()
            .find(|d| d.namespace.eq_ignore_ascii_case(lookup_key))
    }

    /// Cold descriptor for a single Tier-0 `system.*` capability namespace path for the current caller.
    pub fn describe_namespace(&self, path: &NamespacePath) -> Result<NamespaceDescriptor, S2Error> {
        self.describe_namespace_for_caller(path, self.caller_ring, self.caller_read_only)
    }

    /// Reconciled descriptor for a single Tier-0 `system.*` capability namespace path evaluated
    /// for an explicit `caller_ring` and `read_only` daemon posture.
    pub fn describe_namespace_for_caller(
        &self,
        path: &NamespacePath,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Result<NamespaceDescriptor, S2Error> {
        if let Some(desc) = self.reconciled_capability_descriptor(path, caller_ring, read_only) {
            return Ok(desc);
        }
        Err(self.enrich_capability_unavailable(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.host_label(),
            reason: format!("capability `{}` is not registered on this host", path.canonical),
            siblings: Vec::new(),
        }))
    }

    /// Executes a `capabilities` [`WireQuery`] reconciled for an explicit `caller_ring` and
    /// `read_only` daemon posture (used by HTTP/Web callers so `caller_permitted` and `status`
    /// reflect their actual trust ring).
    pub fn execute_capabilities_for_caller(
        &self,
        query: WireQuery,
        point_key: Option<&str>,
        details: bool,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Result<S2Response, S2Error> {
        let mut rows: Vec<NamespaceCapabilityRow> = self
            .reconciled_capabilities(caller_ring, read_only)
            .iter()
            .map(NamespaceDescriptor::to_capability_row)
            .collect();
        if let Some(k) = point_key {
            let normalized = NamespacePath::parse(k)
                .map(|p| p.canonical)
                .unwrap_or_else(|_| k.to_owned());
            rows.retain(|r| {
                r.namespace.eq_ignore_ascii_case(&normalized)
                    || r.namespace.eq_ignore_ascii_case(k)
            });
            if rows.is_empty() {
                return Err(S2Error::NotFound {
                    domain: "capabilities".into(),
                    id: k.to_owned(),
                });
            }
        }
        finish_permitted_query(
            permit_for_ring(CanonicalDomain::Capabilities, caller_ring, &self.policy()),
            CanonicalDomain::Capabilities,
            Archetype::topology_and_bindings,
            &rows,
            query,
            details,
        )
    }

    /// Mutates a capability namespace using a raw MIME-typed byte payload (used by CLI `--in` and HTTP `PUT`).
    pub fn execute_namespace_set_blob(
        &self,
        path: &NamespacePath,
        args: &[String],
        mime: &str,
        bytes: &[u8],
        dry_run: bool,
    ) -> Result<S2Response, S2Error> {
        self.normalized_set(path,args,Some((mime,bytes)),dry_run)
    }

    pub(super) fn host_label(&self) -> String {
        self.adapter
            .host_facts()
            .map(|f| f.hostname)
            .unwrap_or_else(|_| self.adapter.info().adapter_id)
    }

    pub(super) fn provider_get(
        &self,
        path: &NamespacePath,
        mime_hint: Option<&str>,
        query: Option<WireQuery>,
        details: bool,
        capture_opts: Option<DisplayCaptureOptions>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        if path.collection.as_deref().unwrap_or(&path.canonical) == "system.conditions" {
            let mut rows = conditions::observe(self.adapter.as_ref());
            if let Some((_,id))=path.canonical.split_once('/') {
                rows.retain(|c|c.id.eq_ignore_ascii_case(id));
                if rows.is_empty() {
                    return Err(S2Error::NotFound {domain:"system.conditions".into(),id:id.into()});
                }
            }
            return finish_typed_wire_query(
                self.caller_ring,
                "system.conditions", "Conditions", s2_spec::Condition::schema(),
                &rows, query.unwrap_or_default(), details,
            );
        }
        if path.item_key.is_none() {
            match path.canonical.as_str() {
                "system.audio.devices" | "system.audio.devices.playback" | "system.audio.devices.recording" => {
                    let rows = self.audio_inventory(&path.canonical)?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::AudioDeviceRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.clipboard.mime" => {
                    let rows = self
                        .adapter
                        .namespace_clipboard_mimes()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::ClipboardMimeEntry::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.display" => {
                    let monitors = self
                        .adapter
                        .namespace_display_monitors()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    let primary = monitors
                        .iter()
                        .find(|m| m.primary)
                        .or_else(|| monitors.first());
                    let mut entries = std::collections::BTreeMap::new();
                    entries.insert("monitor_count".into(), serde_json::json!(monitors.len()));
                    entries.insert(
                        "primary".into(),
                        serde_json::json!(primary.map(|m| m.id.as_str()).unwrap_or("")),
                    );
                    entries.insert(
                        "resolution".into(),
                        serde_json::json!(
                            primary
                                .map(|m| format!("{}x{}", m.width, m.height))
                                .unwrap_or_default()
                        ),
                    );
                    entries.insert("preview_width".into(), serde_json::json!(320));
                    let backend = self
                        .adapter
                        .namespace_capabilities()
                        .into_iter()
                        .find(|d| d.namespace == "system.display")
                        .map(|d| d.backend)
                        .unwrap_or_else(|| self.adapter.info().adapter_id);
                    return Ok(S2Response::NamespaceRead(NamespaceReadReport {
                        namespace: "system.display".into(),
                        kind: NamespaceKind::Subtree,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Public,
                        backend,
                        value: NamespaceValue::Subtree { entries },
                    }));
                }
                "system.display.monitors" => {
                    let rows = self
                        .adapter
                        .namespace_display_monitors()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::DisplayMonitorRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.display.capture" => {
                    return self.execute_display_capture(
                        path,
                        None,
                        false,
                        capture_opts,
                        output_format,
                    );
                }
                "system.display.preview" => {
                    return self.execute_display_capture(
                        path,
                        None,
                        true,
                        capture_opts,
                        output_format,
                    );
                }
                "system.console.vts" => {
                    let rows = self
                        .adapter
                        .namespace_console_vts()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::ConsoleVtRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.packages" => {
                    let rows = self
                        .adapter
                        .namespace_packages()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::PackageRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.power.batteries" => {
                    let rows = self.adapter.batteries().ok_or_else(|| S2Error::CapabilityUnavailable {
                        namespace: path.canonical.clone(), host: self.adapter.info().adapter_id,
                        reason: "System battery inventory is unavailable.".into(),
                        siblings: vec!["system.power.telemetry".into()],
                    })?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::BatteryReading::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.power.coverage" => {
                    let rows = readiness::coverage(self.adapter.as_ref())?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::PowerCoverage::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.power.thermal" => {
                    let rows = self.adapter.thermal_readings();
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::ThermalReading::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.power.telemetry" => {
                    let rows = self.adapter.power_telemetry()?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::PowerTelemetry::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.diagnostics" => {
                    let rows = self.adapter.diagnostics()?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::DiagnosticReading::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.power.inhibitors" => {
                    let rows = self.adapter.power_inhibitors()?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::PowerInhibitor::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.power.readiness" => {
                    let rows = [readiness::observe(self.adapter.as_ref())?];
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::PowerReadiness::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.power.history" => {
                    let rows = self.adapter.power_history()?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical, "Capability Collection", s2_spec::PowerEvent::schema(),
                        &rows, query.unwrap_or_default(), details,
                    );
                }
                "system.packages.suggestions" => {
                    let rows = self.adapter.package_suggestions()?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::PackageSuggestion::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.packages.updates" => {
                    let rows = self
                        .adapter
                        .namespace_package_updates()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    return finish_typed_wire_query(
                        self.caller_ring,
                        &path.canonical,
                        "Capability Collection",
                        s2_spec::PackageRecord::schema(),
                        &rows,
                        query.unwrap_or_default(),
                        details,
                    );
                }
                "system.console" => {
                    return self.execute_console_read(path, None, mime_hint, output_format);
                }
                _ => {}
            }
        } else if path.collection.as_deref() == Some("system.console")
            && path.member.is_none()
            && let Some(vt_key) = path.item_key.as_deref()
        {
            return self.execute_console_read(path, Some(vt_key), mime_hint, output_format);
        } else if path.collection.as_deref() == Some("system.display.capture")
            && path.member.is_none()
            && let Some(item_key) = path.item_key.as_deref()
        {
            return self.execute_display_capture(
                path,
                Some(item_key),
                false,
                capture_opts,
                output_format,
            );
        } else if path.collection.as_deref() == Some("system.display.preview")
            && path.member.is_none()
            && let Some(item_key) = path.item_key.as_deref()
        {
            return self.execute_display_capture(
                path,
                Some(item_key),
                true,
                capture_opts,
                output_format,
            );
        } else if path.collection.as_deref() == Some("system.display.monitors")
            && let Some(item_key) = path.item_key.as_deref()
        {
            return match path.member.as_deref() {
                None => {
                    let monitors = self
                        .adapter
                        .namespace_display_monitors()
                        .map_err(|e| self.enrich_capability_unavailable(e))?;
                    let mon = monitors
                        .into_iter()
                        .find(|m| m.id.eq_ignore_ascii_case(item_key))
                        .ok_or_else(|| S2Error::NotFound {
                            domain: "system.display.monitors".into(),
                            id: item_key.to_owned(),
                        })?;
                    let mut entries = std::collections::BTreeMap::new();
                    entries.insert("id".into(), serde_json::json!(mon.id));
                    entries.insert("native_id".into(), serde_json::json!(mon.native_id));
                    entries.insert("name".into(), serde_json::json!(mon.name));
                    entries.insert("width".into(), serde_json::json!(mon.width));
                    entries.insert("height".into(), serde_json::json!(mon.height));
                    entries.insert("x".into(), serde_json::json!(mon.x));
                    entries.insert("y".into(), serde_json::json!(mon.y));
                    entries.insert("refresh_hz".into(), serde_json::json!(mon.refresh_hz));
                    entries.insert("scale".into(), serde_json::json!(mon.scale));
                    entries.insert("primary".into(), serde_json::json!(mon.primary));
                    let backend = self
                        .adapter
                        .namespace_capabilities()
                        .into_iter()
                        .find(|d| d.namespace == "system.display.monitors")
                        .map(|d| d.backend)
                        .unwrap_or_else(|| self.adapter.info().adapter_id);
                    Ok(S2Response::NamespaceRead(NamespaceReadReport {
                        namespace: path.canonical.clone(),
                        kind: NamespaceKind::Subtree,
                        access: NamespaceAccess::Ro,
                        sensitivity: NamespaceSensitivity::Public,
                        backend,
                        value: NamespaceValue::Subtree { entries },
                    }))
                }
                Some("capture") => self.execute_display_capture(
                    path,
                    Some(item_key),
                    false,
                    capture_opts,
                    output_format,
                ),
                Some("preview") => self.execute_display_capture(
                    path,
                    Some(item_key),
                    true,
                    capture_opts,
                    output_format,
                ),
                Some(other) => Err(self.enrich_capability_unavailable(
                    S2Error::CapabilityUnavailable {
                        namespace: path.canonical.clone(),
                        host: self.host_label(),
                        reason: format!(
                            "display monitor `{item_key}` does not expose property `{other}` (supported: capture, preview)"
                        ),
                        siblings: Vec::new(),
                    },
                )),
            };
        }

        if path.canonical == "system.power"
            || path.canonical == "system.power.reboot_required"
            || path.canonical == "system.power.wol"
            || path.canonical == "system.power.wol.cache"
        {
            return self.execute_power_get(path);
        }
        if path.canonical == "system.session" || path.canonical == "system.session.uptime" {
            return self.execute_session_get(path);
        }
        if path.canonical == "system.substrate" || path.canonical == "system.substrate.uptime" {
            return self.execute_substrate_get(path);
        }
        if path.canonical == "system.packages.managers" {
            return self.execute_package_managers_get(path);
        }
        if path.canonical == "system.update" {
            return self.execute_system_update_get(path);
        }

        self.adapter
            .namespace_get(path, mime_hint)
            .map(S2Response::NamespaceRead)
            .map_err(|e| self.enrich_capability_unavailable(e))
    }

    fn execute_package_managers_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let managers = self
            .adapter
            .package_managers()
            .map_err(|e| self.enrich_capability_unavailable(e))?;
        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.packages")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);
        let mut entries = std::collections::BTreeMap::new();
        entries.insert("count".into(), serde_json::json!(managers.len()));
        entries.insert("managers".into(), serde_json::json!(managers));
        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::Subtree { entries },
        }))
    }

    fn execute_system_update_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let status = self
            .adapter
            .system_update_status()
            .map_err(|e| self.enrich_capability_unavailable(e))?;
        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.update")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);
        let mut entries = std::collections::BTreeMap::new();
        entries.insert(
            "auto_update_enabled".into(),
            serde_json::json!(status.auto_update_enabled),
        );
        entries.insert(
            "auto_update_schedule".into(),
            serde_json::json!(status.auto_update_schedule),
        );
        entries.insert("state".into(), serde_json::json!(status.state));
        entries.insert(
            "last_run_at_ms".into(),
            serde_json::json!(status.last_run_at_ms),
        );
        entries.insert("last_outcome".into(), serde_json::json!(status.last_outcome));
        entries.insert("tracks".into(), serde_json::json!(status.tracks));
        entries.insert(
            "pending_software_count".into(),
            serde_json::json!(status.pending_software_count),
        );
        entries.insert(
            "pending_security_count".into(),
            serde_json::json!(status.pending_security_count),
        );
        entries.insert(
            "pending_firmware_count".into(),
            serde_json::json!(status.pending_firmware_count),
        );
        entries.insert(
            "firmware_updates".into(),
            serde_json::json!(status.firmware_updates),
        );
        entries.insert(
            "reboot_required".into(),
            serde_json::json!(status.reboot_required),
        );
        entries.insert("supports_run".into(), serde_json::json!(status.supports_run));
        entries.insert("detail".into(), serde_json::json!(status.detail));
        entries.insert("active_job".into(), serde_json::json!(status.active_job));
        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend,
            value: NamespaceValue::Subtree { entries },
        }))
    }

    fn execute_power_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let status = self
            .adapter
            .power_status()
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        // Opportunistically refresh this host's own NIC MACs in the local WoL cache.
        if let Ok(facts) = self.adapter.host_facts() {
            self.wol_cache
                .record_host_nics(&facts.hostname, Some(&facts.os_family), &status.wol_nics);
        }

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.power")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        match path.canonical.as_str() {
            "system.power" => {
                let mut entries = std::collections::BTreeMap::new();
                entries.insert(
                    "reboot_required".into(),
                    serde_json::json!(status.reboot_required),
                );
                entries.insert(
                    "reboot_reasons".into(),
                    serde_json::json!(status.reboot_reasons),
                );
                entries.insert(
                    "supports_suspend".into(),
                    serde_json::json!(status.supports_suspend),
                );
                entries.insert("wol_nics".into(), serde_json::json!(status.wol_nics));
                entries.insert(
                    "pending_action".into(),
                    serde_json::json!(status.pending_action),
                );
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            "system.power.reboot_required" => {
                let mut entries = std::collections::BTreeMap::new();
                entries.insert(
                    "reboot_required".into(),
                    serde_json::json!(status.reboot_required),
                );
                entries.insert("reasons".into(), serde_json::json!(status.reboot_reasons));
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            "system.power.wol" => {
                let mut entries = std::collections::BTreeMap::new();
                entries.insert("nics".into(), serde_json::json!(status.wol_nics));
                entries.insert("count".into(), serde_json::json!(status.wol_nics.len()));
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            "system.power.wol.cache" => {
                let cached = self.wol_cache.list();
                let mut entries = std::collections::BTreeMap::new();
                entries.insert("entries".into(), serde_json::json!(cached));
                entries.insert("count".into(), serde_json::json!(cached.len()));
                Ok(S2Response::NamespaceRead(NamespaceReadReport {
                    namespace: path.canonical.clone(),
                    kind: NamespaceKind::Property,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Public,
                    backend: "s2/wol-cache".into(),
                    value: NamespaceValue::Subtree { entries },
                }))
            }
            _ => unreachable!(),
        }
    }

    fn execute_session_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let overview = self
            .adapter
            .session_overview()
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.session")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        if path.canonical == "system.session" {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert(
                "active_count".into(),
                serde_json::json!(overview.active_count),
            );
            entries.insert(
                "primary_user".into(),
                serde_json::json!(overview.primary_user),
            );
            entries.insert(
                "uptime_secs".into(),
                serde_json::json!(overview.uptime_secs),
            );
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(overview.uptime_secs.map(s2_spec::format_uptime_compact)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(overview.started_at_ms),
            );
            entries.insert("locked".into(), serde_json::json!(overview.locked));
            entries.insert(
                "lock_supported".into(),
                serde_json::json!(overview.lock_supported),
            );
            entries.insert("sessions".into(), serde_json::json!(overview.sessions));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        } else {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("active".into(), serde_json::json!(overview.active_count > 0));
            entries.insert(
                "active_count".into(),
                serde_json::json!(overview.active_count),
            );
            entries.insert("user".into(), serde_json::json!(overview.primary_user));
            entries.insert("uptime_secs".into(), serde_json::json!(overview.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(overview.uptime_secs.map(s2_spec::format_uptime_compact)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(overview.started_at_ms),
            );
            entries.insert("locked".into(), serde_json::json!(overview.locked));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        }
    }

    fn execute_substrate_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let info = self.substrate_info();
        let backend = self.adapter.info().adapter_id;
        if path.canonical == "system.substrate" {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("version".into(), serde_json::json!(info.version));
            entries.insert("pid".into(), serde_json::json!(info.pid));
            entries.insert("uptime_secs".into(), serde_json::json!(info.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(s2_spec::format_uptime_compact(info.uptime_secs)),
            );
            entries.insert("started_at_ms".into(), serde_json::json!(info.started_at_ms));
            entries.insert(
                "init_supervisor".into(),
                serde_json::json!(info.init_supervisor),
            );
            entries.insert("binary_path".into(), serde_json::json!(info.binary_path));
            entries.insert(
                "restart_supported".into(),
                serde_json::json!(info.restart_supported),
            );
            entries.insert("elevation".into(), serde_json::json!(info.elevation));
            entries.insert("caller_user".into(), serde_json::json!(info.caller_user));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        } else {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("uptime_secs".into(), serde_json::json!(info.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(s2_spec::format_uptime_compact(info.uptime_secs)),
            );
            entries.insert("started_at_ms".into(), serde_json::json!(info.started_at_ms));
            entries.insert("pid".into(), serde_json::json!(info.pid));
            entries.insert("version".into(), serde_json::json!(info.version));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        }
    }

    pub(super) fn execute_console_read(
        &self,
        path: &NamespacePath,
        vt_key: Option<&str>,
        mime_hint: Option<&str>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let screen = self
            .adapter
            .namespace_console_screen(vt_key)
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.console")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        let norm_hint = mime_hint
            .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase());

        let value = if output_format == Some(S2OutputFormat::ImagePng)
            || norm_hint.as_deref() == Some("image/png")
        {
            #[cfg(not(feature = "media"))]
            return Err(S2Error::Adapter("Console PNG requires the media feature".into()));
            #[cfg(feature = "media")]
            {
            let (w, h, rgb) = s2_spec::rasterize_console_rgb(&screen);
            let png = crate::display::encode_png_deflate_rgb(w, h, &rgb);
            let bytes = png.len() as u64;
            NamespaceValue::Blob {
                mime: "image/png".into(),
                bytes,
                text: None,
                preview: format!(
                    "console {} ({}x{} cells -> {}x{} px PNG)",
                    screen.id, screen.cols, screen.rows, w, h
                ),
                raw_bytes: png,
            }
            }
        } else if output_format == Some(S2OutputFormat::TextAnsi)
            || norm_hint.as_deref() == Some("text/x-ansi")
        {
            let ansi = screen.ansi_text();
            let raw_bytes = ansi.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview = ansi.lines().next().unwrap_or("").to_owned();
            NamespaceValue::Blob {
                mime: "text/x-ansi; charset=utf-8".into(),
                bytes,
                text: Some(ansi),
                preview,
                raw_bytes,
            }
        } else if output_format == Some(S2OutputFormat::TextPlain)
            || norm_hint.as_deref() == Some("text/plain")
        {
            let plain = screen.plain_text();
            let raw_bytes = plain.as_bytes().to_vec();
            let bytes = raw_bytes.len() as u64;
            let preview = plain.lines().next().unwrap_or("").to_owned();
            NamespaceValue::Blob {
                mime: "text/plain; charset=utf-8".into(),
                bytes,
                text: Some(plain),
                preview,
                raw_bytes,
            }
        } else {
            NamespaceValue::ConsoleScreen(screen)
        };

        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value,
        }))
    }

    #[cfg(not(feature = "media"))]
    pub(super) fn execute_display_capture(
        &self,
        path: &NamespacePath,
        _: Option<&str>,
        _: bool,
        _: Option<DisplayCaptureOptions>,
        _: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        Err(S2Error::CapabilityUnavailable {
            namespace: path.canonical.clone(),
            host: self.host_label(),
            reason: "Display capture requires the media feature".into(),
            siblings: Vec::new(),
        })
    }

    #[cfg(feature = "media")]
    pub(super) fn execute_display_capture(
        &self,
        path: &NamespacePath,
        monitor_key: Option<&str>,
        is_preview: bool,
        capture_opts: Option<DisplayCaptureOptions>,
        output_format: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let mut opts = capture_opts.unwrap_or_else(|| {
            if is_preview {
                DisplayCaptureOptions::preview()
            } else {
                DisplayCaptureOptions::default()
            }
        });
        if let Some(w) = opts.width {
            opts.width = Some(DisplayCaptureOptions::validate_width(w).map_err(|message| {
                S2Error::Parse {
                    message,
                    hint: "Specify width between 32 and 3840 pixels (e.g. `width=320`).".into(),
                }
            })?);
        }

        let raw = self
            .adapter
            .capture_display_screenshot(monitor_key, opts)
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let (w, h, rgb) = match opts.width {
            Some(target_w) if raw.width > target_w => {
                display::resize_rgb_aspect(&raw.rgb, raw.width, raw.height, target_w)
            }
            _ => (raw.width, raw.height, raw.rgb),
        };
        let sized = RawDisplayImage {
            monitor_id: raw.monitor_id,
            width: w,
            height: h,
            native_width: raw.native_width,
            native_height: raw.native_height,
            rgb,
        };

        let prefer_jpeg = output_format.is_some_and(S2OutputFormat::prefers_jpeg);
        let encode_opts = DisplayCaptureOptions {
            width: None,
            mode: opts.mode,
            compression: opts.compression,
        };
        let encoded =
            display::encode_display_with_ladder(self.adapter.as_ref(), &sized, encode_opts, prefer_jpeg);

        let len = encoded.bytes.len();
        let mode = opts.mode.as_str();
        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.display.capture")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend,
            value: NamespaceValue::Blob {
                mime: encoded.mime.clone(),
                bytes: len as u64,
                text: None,
                preview: format!("{} {w}x{h} ({mode}, {len} B, {})", encoded.mime, encoded.encoder),
                raw_bytes: encoded.bytes,
            },
        }))
    }

    pub(super) fn execute_namespace_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<S2Response, S2Error> {
        self.normalized_set(path,args,None,dry_run)
    }

    pub(super) fn execute_namespace_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry_run: bool,
    ) -> Result<S2Response, S2Error> {
        match path.canonical.as_str() {
            "system.power.reboot" | "system.power.restart" => {
                let delay = s2_spec::parse_power_delay_secs(args).map_err(|message| {
                    S2Error::Parse {
                        message,
                        hint: "Example: `s2 run power.reboot delay=5s --dry-run`.".into(),
                    }
                })?;
                return self
                    .adapter
                    .power_action("reboot", delay, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.shutdown" | "system.power.poweroff" => {
                let delay = s2_spec::parse_power_delay_secs(args).map_err(|message| {
                    S2Error::Parse {
                        message,
                        hint: "Example: `s2 run power.shutdown delay=5s --dry-run`.".into(),
                    }
                })?;
                return self
                    .adapter
                    .power_action("shutdown", delay, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.suspend" | "system.power.sleep" => {
                let delay = if args.is_empty() {
                    1
                } else {
                    s2_spec::parse_power_delay_secs(args).map_err(|message| S2Error::Parse {
                        message,
                        hint: "Example: `s2 run power.suspend --dry-run`.".into(),
                    })?
                };
                return self
                    .adapter
                    .power_action("suspend", delay, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.cancel" => {
                return self
                    .adapter
                    .power_action("cancel", 0, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.power.wake" => {
                return self
                    .execute_power_wake(args, dry_run)
                    .map(S2Response::NamespaceReceipt);
            }
            "system.session.lock" => {
                return self
                    .adapter
                    .session_lock(dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.substrate.restart" => {
                return self
                    .adapter
                    .substrate_restart(dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.refresh" => {
                return self
                    .adapter
                    .package_action("refresh", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.upgrade" => {
                return self
                    .adapter
                    .package_action("upgrade", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.suggestions.install" => {
                return suggestions::install(self.adapter.as_ref(), args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.install" => {
                return self
                    .adapter
                    .package_action("install", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.packages.remove" => {
                return self
                    .adapter
                    .package_action("remove", args, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.update.check" => {
                return self
                    .adapter
                    .system_update_check(dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            "system.update.run" => {
                let (scope, auto_reboot) =
                    s2_spec::parse_update_run_args(args).map_err(|message| S2Error::Parse {
                        message,
                        hint: "Example: `s2 run update.run scope=all --dry-run` or `s2 fleet/all run update.run scope=software`.".into(),
                    })?;
                return self
                    .adapter
                    .system_update_run(scope, auto_reboot, dry_run)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e));
            }
            _ => {}
        }

        self.adapter
            .namespace_run(path, args, dry_run)
            .map(S2Response::NamespaceReceipt)
            .map_err(|e| self.enrich_capability_unavailable(e))
    }

    /// Executes or dry-run plans `system.power.wake <mac-or-cached-hostname>`.
    pub fn execute_power_wake(
        &self,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let raw_target = args
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| S2Error::Parse {
                message: "missing target for `system.power.wake`".into(),
                hint: "Pass a MAC address (`aa:bb:cc:dd:ee:ff`) or cached fleet hostname (e.g. `s2 run power.wake test-popos --dry-run`).".into(),
            })?;

        let raw_target = raw_target
            .strip_prefix("target=")
            .or_else(|| raw_target.strip_prefix("mac="))
            .unwrap_or(raw_target)
            .trim();

        let (mac_bytes, resolved_host, broadcast_ip) =
            if let Ok(mac) = s2_spec::parse_mac_address(raw_target) {
                let explicit_bcast = args.iter().skip(1).find_map(|a| {
                    a.trim()
                        .strip_prefix("broadcast=")
                        .map(|v| v.trim().to_owned())
                });
                (mac, None, explicit_bcast)
            } else if let Some(entry) = self.wol_cache.lookup_hostname(raw_target) {
                let mac = s2_spec::parse_mac_address(&entry.mac).map_err(|e| {
                    S2Error::Adapter(format!("cached MAC for `{}` is invalid: {e}", entry.hostname))
                })?;
                (mac, Some(entry.hostname), entry.broadcast_ip)
            } else {
                return Err(S2Error::NotFound {
                    domain: "wol_cache".into(),
                    id: raw_target.to_owned(),
                });
            };

        let mac_fmt = s2_spec::format_mac_address(mac_bytes);
        let label = match &resolved_host {
            Some(h) => format!("{h} ({mac_fmt})"),
            None => mac_fmt.clone(),
        };
        let bcast_desc = broadcast_ip
            .as_deref()
            .map(|ip| format!("{ip}:9 + 255.255.255.255:9"))
            .unwrap_or_else(|| "255.255.255.255:9".to_owned());

        if dry_run {
            return Ok(NamespaceReceipt {
                namespace: "system.power.wake".into(),
                verb: "run".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend: "s2/wol-udp".into(),
                elevation_required: false,
                elapsed_ms: 0,
                previous: None,
                current: Some(serde_json::json!({
                    "target": label,
                    "mac": mac_fmt,
                    "destinations": bcast_desc,
                })),
                message: format!(
                    "[dry-run] Would broadcast 102-byte Wake-on-LAN magic packet for {label} via UDP {bcast_desc}."
                ),
                native_action: Some(format!("udp-wol-magic {mac_fmt} -> {bcast_desc}")),
                inspect_cmd: Some("s2 get power.wol".into()),
            });
        }

        let destinations = send_wol_magic_packet(mac_bytes, broadcast_ip.as_deref())
            .map_err(S2Error::Adapter)?;

        Ok(NamespaceReceipt {
            namespace: "system.power.wake".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: "s2/wol-udp".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({
                "target": label,
                "mac": mac_fmt,
                "destinations": destinations,
            })),
            message: format!(
                "Sent 102-byte Wake-on-LAN magic packet for {label} to {}.",
                destinations.join(", ")
            ),
            native_action: Some(format!(
                "udp-wol-magic {mac_fmt} -> {}",
                destinations.join(", ")
            )),
            inspect_cmd: Some("s2 lan".into()),
        })
    }

    pub(super) fn validate_namespace_ref_arg(
        &self,
        path: &NamespacePath,
        args: &[String],
    ) -> Result<(), S2Error> {
        let Some(target_id) = args.first() else {
            return Ok(());
        };
        let ref_collection: Option<String> = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace.eq_ignore_ascii_case(&path.canonical))
            .and_then(|d| {
                d.value_type
                    .strip_prefix("ref(")
                    .and_then(|s| s.strip_suffix(')'))
                    .map(ToOwned::to_owned)
            });
        let Some(collection) = ref_collection else {
            return Ok(());
        };

        if matches!(
            collection.as_str(),
            "system.audio.devices"
                | "system.audio.devices.playback"
                | "system.audio.devices.recording"
        ) && let Ok(devices) = self.adapter.namespace_audio_devices()
        {
            let matching_dir: Vec<_> = devices
                .into_iter()
                .filter(|d| match collection.as_str() {
                    "system.audio.devices.playback" => d.direction == AudioDirection::Playback,
                    "system.audio.devices.recording" => d.direction == AudioDirection::Recording,
                    _ => true,
                })
                .collect();
            if !matching_dir
                .iter()
                .any(|d| d.id.eq_ignore_ascii_case(target_id))
            {
                let valid: Vec<&str> = matching_dir.iter().map(|d| d.id.as_str()).collect();
                let hint = if valid.is_empty() {
                    format!("No active devices available in `{collection}`.")
                } else {
                    format!(
                        "Valid `{collection}` IDs: {} (inspect with `s2 {collection}`).",
                        valid.join(", ")
                    )
                };
                return Err(S2Error::Query {
                    domain: path.canonical.clone(),
                    message: format!(
                        "unknown reference ID `{target_id}` for `{}`",
                        path.canonical
                    ),
                    hint,
                });
            }
        }
        Ok(())
    }

    pub(super) fn enrich_capability_unavailable(&self, err: S2Error) -> S2Error {
        let S2Error::CapabilityUnavailable {
            namespace,
            host,
            reason,
            mut siblings,
        } = err
        else {
            return err;
        };

        if siblings.is_empty() {
            let caps = self.adapter.namespace_capabilities();
            let parent_prefix = NamespacePath::parse(&namespace)
                .map(|p| p.parent_prefix())
                .unwrap_or_else(|_| match namespace.rsplit_once('.') {
                    Some((p, _)) => p.to_owned(),
                    None => namespace.clone(),
                });
            let prefix_dot = format!("{parent_prefix}.");

            let mut found: BTreeSet<String> = caps
                .iter()
                .filter(|d| {
                    !d.namespace.eq_ignore_ascii_case(&namespace)
                        && (d.namespace.eq_ignore_ascii_case(&parent_prefix)
                            || d.namespace
                                .to_ascii_lowercase()
                                .starts_with(&prefix_dot.to_ascii_lowercase()))
                })
                .map(|d| d.namespace.clone())
                .collect();

            if found.is_empty() {
                for d in &caps {
                    if let Ok(parsed) = NamespacePath::parse(&d.namespace)
                        && let Some(root) = parsed.top_level_namespace()
                    {
                        found.insert(root);
                    }
                }
            }
            siblings = found.into_iter().collect();
        }

        let resolved_host = if host.trim().is_empty() {
            self.host_label()
        } else {
            host
        };

        S2Error::CapabilityUnavailable {
            namespace,
            host: resolved_host,
            reason,
            siblings,
        }
    }
}
