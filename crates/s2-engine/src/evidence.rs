//! Registration describes a provider. Only a completed, authorized read supplies
//! observation evidence. History is bounded by the static catalog, never by IDs.
use super::*;
use s2_spec::{
    CapabilityStatus, HistoricalSignal, ObservationEvidence as Evidence,
    catalog::{Catalog, ResourceNode, Shape},
};
use std::collections::BTreeMap;

pub(super) fn signal(basis: &str, source: &str, confidence: &str) -> Evidence {
    Evidence {
        gap: None,
        basis: basis.into(),
        source: source.into(),
        confidence: confidence.into(),
        observed_at_ms: crate::adapter::now_epoch_ms(),
        last_known: None,
    }
}

pub(super) fn declaration(
    d: &NamespaceDescriptor,
    setup: Option<s2_spec::SetupItemStatus>,
) -> Evidence {
    let (basis, confidence) = match d.availability.status {
        CapabilityStatus::Unsupported => ("unsupported", "high"),
        CapabilityStatus::PermissionDenied => ("denied", "high"),
        CapabilityStatus::HardwareAbsent => ("provider_absent", "medium"),
        CapabilityStatus::SessionUnavailable => ("session_unavailable", "medium"),
        CapabilityStatus::Available => ("declared", "unknown"),
    };
    let mut result = signal(basis, "catalog", confidence);
    crate::gaps::declaration(d, &mut result, setup);
    result
}

#[derive(Default)]
pub(super) struct History(Mutex<BTreeMap<&'static str, HistoricalSignal>>);
impl History {
    pub(super) fn decorate(&self, nodes: &mut [NamespaceDescriptor]) {
        let Ok(store) = self.0.lock() else { return };
        for node in nodes {
            if node.availability.caller_permitted
                && let Some(e) = &mut node.availability.evidence
            {
                e.last_known = store.get(node.namespace.as_str()).cloned();
            }
        }
    }
    fn update(&self, key: &'static str, ev: &mut Evidence) {
        let Ok(mut store) = self.0.lock() else { return };
        let previous = store.get(key).cloned();
        if let Some(p) = &previous
            && p.observed_at_ms <= ev.observed_at_ms
            && ev
                .last_known
                .as_ref()
                .is_none_or(|h| h.observed_at_ms < p.observed_at_ms)
        {
            ev.last_known = previous.clone();
        }
        if matches!(
            ev.basis.as_str(),
            "unknown"
                | "unavailable"
                | "firmware_only"
                | "incomplete"
                | "inapplicable"
                | "declared"
                | "unresolved"
                | "empty_inventory"
                | "filtered"
        ) {
            return;
        }
        if previous.is_none_or(|p| p.observed_at_ms <= ev.observed_at_ms) {
            store.insert(
                key,
                HistoricalSignal {
                    state: ev.basis.clone(),
                    source: ev.source.clone(),
                    observed_at_ms: ev.observed_at_ms,
                },
            );
        }
    }
}

pub(super) fn support_source(t: &s2_spec::PowerTelemetry) -> &str {
    match t.support_basis() {
        "firmware_only" => "linux/acpi",
        "driver_bound" => "linux/acpi/driver",
        _ => &t.backend,
    }
}

fn classify(n: &ResourceNode, r: &S2Response) -> Evidence {
    let source = n.path;
    let (basis, confidence) = match r {
        S2Response::NamespaceRead(report) => match &report.value {
            NamespaceValue::Null if n.path == "system.power.pending" => ("inapplicable", "high"),
            NamespaceValue::Null => ("unknown", "unknown"),
            NamespaceValue::Bool { value: false }
                if matches!(
                    n.path,
                    "system.power.sleep.available" | "system.power.hibernate.available"
                ) =>
            {
                ("disabled", "high")
            }
            NamespaceValue::String { value } if value == "unknown" => ("unknown", "unknown"),
            NamespaceValue::Subtree { .. } => ("snapshot", "medium"),
            _ if n.path == "system.thermal.pressure" => ("derived", "medium"),
            _ => ("observed", "high"),
        },
        S2Response::QueryResult {
            total_unfiltered, ..
        } if *total_unfiltered == 0 => ("empty_inventory", "unknown"),
        S2Response::QueryResult { .. } if n.path == "system.thermal.readings" => {
            ("sensor_reading", "high")
        }
        S2Response::QueryResult { .. }
            if matches!(
                n.path,
                "system.power.readiness" | "system.power.coverage" | "system.condition.inventory"
            ) =>
        {
            ("derived", "medium")
        }
        S2Response::QueryResult { .. } if n.shape == Shape::Inventory => ("enumerated", "high"),
        S2Response::QueryResult { .. } => ("snapshot", "medium"),
        _ => ("observed", "high"),
    };
    signal(basis, source, confidence)
}

impl S2Engine {
    /// Explicit detailed catalog only. Observe inventories once, without
    /// starting streams, codecs or drive probes. Only a single ambiguous battery slot can request a bounded historical observation.
    pub(super) fn inventory_evidence(
        &self,
        nodes: &mut [NamespaceDescriptor],
        ring: TrustRing,
        read_only: bool,
    ) -> Option<s2_spec::PowerTelemetry> {
        let allowed = |path: &str| {
            self.check_policy(path, PolicyVerb::Read, ring, read_only)
                .is_ok()
        };
        let mut power = None;
        let mut audio = None;
        for node in nodes {
            let name = node.namespace.as_str();
            let a = &mut node.availability;
            if !a.implemented || !a.caller_permitted || !allowed(name) {
                continue;
            }
            let mut e = match name {
                "system.power.source"
                | "system.power.external.online"
                | "system.power.sleep.available"
                | "system.power.hibernate.available"
                    if allowed("system.power") =>
                {
                    let data = power.get_or_insert_with(|| self.adapter.power_snapshot().ok());
                    if let Some((t, _)) = data {
                        let v = match name {
                            "system.power.source" => s2_spec::context::power::source(t)
                                .filter(|s| s != "unknown")
                                .map(|_| true),
                            "system.power.external.online" => t.external_online,
                            "system.power.sleep.available" => t.suspend_available,
                            _ => t.hibernate_available,
                        };
                        match v {
                            None => signal("unknown", &t.backend, "unknown"),
                            Some(false) if name.ends_with(".available") => {
                                signal("disabled", &t.backend, "high")
                            }
                            _ => signal("observed", &t.backend, "high"),
                        }
                    } else {
                        signal("unavailable", "power", "unknown")
                    }
                }
                "system.power.battery.supported"
                | "system.power.battery.present"
                | "system.power.battery.inventory"
                    if allowed("system.power.battery")
                        && allowed("system.power.battery.inventory") =>
                {
                    let data = power.get_or_insert_with(|| self.adapter.power_snapshot().ok());
                    match data {
                        None => signal("unavailable", "power", "unknown"),
                        Some((t, packs)) => {
                            if name.ends_with(".supported") {
                                signal(t.support_basis(), support_source(t), t.support_confidence())
                            } else {
                                a.hardware_present = t.battery_present;
                                match t.battery_present {
                                    Some(false) => signal("absent", &t.backend, "high"),
                                    Some(true)
                                        if name.ends_with(".inventory")
                                            && !packs.as_ref().is_some_and(|p| {
                                                t.battery_count == Some(p.len() as u64)
                                            }) =>
                                    {
                                        signal("incomplete", &t.backend, "unknown")
                                    }
                                    Some(true) => signal("present", &t.backend, "high"),
                                    None => signal("unresolved", &t.backend, "unknown"),
                                }
                            }
                        }
                    }
                }
                "system.audio.playback.inventory" | "system.audio.recording.inventory" => {
                    let direction = if name.contains(".recording.") {
                        AudioDirection::Recording
                    } else {
                        AudioDirection::Playback
                    };
                    let devices =
                        audio.get_or_insert_with(|| self.adapter.namespace_audio_devices().ok());
                    match devices {
                        None => signal("unavailable", "audio/endpoints", "unknown"),
                        Some(v) if v.iter().any(|d| d.direction == direction && d.connected) => {
                            signal("connected", "audio/endpoints", "high")
                        }
                        Some(v) if v.iter().any(|d| d.direction == direction) => {
                            signal("enumerated", "audio/endpoints", "medium")
                        }
                        _ => signal("empty_inventory", "audio/endpoints", "unknown"),
                    }
                }
                "system.display.inventory" => match self.adapter.namespace_display_monitors() {
                    Ok(v) if !v.is_empty() => signal("enumerated", "display/monitors", "high"),
                    Ok(_) => signal("empty_inventory", "display/monitors", "unknown"),
                    Err(_) => signal("unavailable", "display/monitors", "unknown"),
                },
                "system.thermal.readings" => {
                    if self
                        .adapter
                        .thermal_readings()
                        .iter()
                        .any(|r| r.temperature_c.is_finite())
                    {
                        signal("sensor_reading", "thermal/sensors", "high")
                    } else {
                        signal("unavailable", "thermal/sensors", "unknown")
                    }
                }
                _ => continue,
            };
            let previous = a.evidence.take();
            e.last_known = previous.as_ref().and_then(|old| old.last_known.clone());
            let t = power.as_ref().and_then(|s| s.as_ref()).map(|(t, _)| t);
            if name == "system.power.battery.present"
                && e.basis == "unresolved"
                && t.is_some_and(|t| {
                    t.battery_bound_drivers == Some(1) && t.battery_firmware_nodes == Some(1)
                })
                && allowed("system.power.battery.supported")
                && let Some(event) = self.adapter.last_battery_presence()
                && e.last_known
                    .as_ref()
                    .is_none_or(|h| h.observed_at_ms < event.observed_at_ms)
            {
                e.last_known = Some(event);
            }
            crate::gaps::explain(name, &mut e, t);
            if e.gap.is_none() {
                e.gap = previous.and_then(|p| p.gap);
            }
            a.evidence = Some(e);
        }
        power.flatten().map(|(t, _)| t)
    }

    pub(super) fn annotate(
        &self,
        path: &NamespacePath,
        mut response: S2Response,
        details: bool,
        explicit: Option<Evidence>,
    ) -> S2Response {
        let Some(n) = Catalog::resolve(path) else {
            return response;
        };
        let mut e = explicit.unwrap_or_else(|| classify(n, &response));
        // Do not record keyed or sensitive activity, caller filters or any content.
        if path.item_key.is_none()
            && !n.path.starts_with("system.clipboard")
            && !n.path.starts_with("system.console")
            && !n.path.starts_with("system.audio")
            && !n.path.starts_with("system.display")
            && !n.path.starts_with("system.capability")
        {
            self.observations.update(n.path, &mut e);
        }
        if details {
            crate::gaps::explain(n.path, &mut e, None);
            match &mut response {
                S2Response::NamespaceRead(r) => match &mut r.value {
                    NamespaceValue::Blob { .. } => {}
                    NamespaceValue::Subtree { entries } => {
                        entries.insert("evidence".into(), serde_json::json!(e));
                    }
                    other => {
                        let v = serde_json::json!(other);
                        let raw = v.get("value").cloned().unwrap_or(Value::Null);
                        *other = NamespaceValue::Subtree {
                            entries: [
                                ("value".into(), raw),
                                ("evidence".into(), serde_json::json!(e)),
                            ]
                            .into_iter()
                            .collect(),
                        };
                        r.kind = NamespaceKind::Subtree;
                    }
                },
                S2Response::QueryResult { evidence, .. } => *evidence = Some(Box::new(e)),
                _ => {}
            }
        }
        response
    }
}

#[test]
fn unknown_does_not_replace_history_and_old_results_never_win() {
    let history = History::default();
    for (at, state) in [
        (100, "present"),
        (101, "unknown"),
        (99, "absent"),
        (102, "unavailable"),
    ] {
        let mut e = signal(state, "fixture", "unknown");
        e.observed_at_ms = at;
        history.update("system.power.battery.present", &mut e);
        if at == 102 {
            let last = e.last_known.unwrap();
            assert_eq!((last.state.as_str(), last.observed_at_ms), ("present", 100));
            assert_eq!(e.basis, "unavailable");
        }
    }
}
