//! Subscription-local diffs over the same authorized observations as capability.inventory.
//! No resident poller or event journal. A concurrent subscriber can share one observation,
//! never another caller's baseline, cursor, policy generation or filtered output.
use crate::{S2Engine, S2Error, WatchSpec, watch::Selection};
use futures_core::Stream;
use futures_util::stream;
use linqr::ir::Delta;
use linqr_stream::{KeyedChange, KeyedView, SnapshotIdentity};
use s2_spec::{
    CapabilityTransition, NamespaceCapabilityRow, PolicyVerb, PowerTelemetry, S2StreamEvent,
    StreamEventKind, TrustRing,
};
use std::{
    collections::{BTreeMap, VecDeque},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};

pub(super) const DOMAIN: &str = "system.capability.transitions";

const MIN_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Samples {
    generation: AtomicU64,
    // Two postures for each of the four rings. Hold the slot through blocking
    // work even if the originating stream is cancelled mid-probe.
    slots: [Arc<Mutex<Option<Arc<Sample>>>>; 8],
}

impl Samples {
    pub(super) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    fn epoch(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}

#[derive(Clone, Default, PartialEq)]
struct Signal {
    state: String,
    gap: Option<String>,
    severity: Option<String>,
    confidence: String,
    source: String,
    explanation: String,
    remediation: Option<String>,
    suggestions: Option<String>,
    hardware: Option<bool>,
    session: Option<bool>,
    setup: Option<String>,
}

impl Signal {
    fn resource(
        r: NamespaceCapabilityRow,
        p: Option<&PowerTelemetry>,
        allow_suggestions: bool,
    ) -> Self {
        let mut confidence = r.confidence.unwrap_or_else(|| "unknown".into());
        let mut source = r.evidence_source.unwrap_or_else(|| "catalog".into());
        let mut state = r.basis.unwrap_or_else(|| r.status.as_str().to_owned());
        if let Some(t) = p {
            let discrete = match r.namespace.as_str() {
                "system.power.source" if state == "observed" => s2_spec::context::power::source(t),
                "system.power.external.online" if state == "observed" => t
                    .external_online
                    .map(|v| if v { "online" } else { "offline" }.into()),
                path if state == "declared"
                    && matches!(
                        path,
                        "system.power.battery.state"
                            | "system.power.plan"
                            | "system.power.governor"
                            | "system.power.sleep.states"
                    ) =>
                {
                    let value = match path {
                        "system.power.plan" => &t.plan,
                        "system.power.governor" => &t.governor,
                        "system.power.sleep.states" => &t.sleep_states,
                        _ => &t.battery_state,
                    };
                    source = t.backend.clone();
                    confidence = if value.is_some() { "high" } else { "unknown" }.into();
                    Some(value.clone().unwrap_or_else(|| "unknown".into()))
                }
                _ => None,
            };
            if let Some(value) = discrete {
                state = value;
            }
        }
        Self {
            state,
            gap: r.gap,
            confidence,
            source,
            explanation: r.explanation.unwrap_or_default(),
            remediation: r.remediation,
            suggestions: if allow_suggestions {
                r.suggestion_ids
            } else {
                None
            },
            hardware: r.hardware_present,
            session: r.session_available,
            setup: r.setup_item_id,
            ..Self::default()
        }
    }

    fn difference(&self, old: &Self) -> Option<&'static str> {
        // Text, timestamps, changing readings and the "last seen" fields never drive a diff.
        match (old.gap.as_ref(), self.gap.as_ref()) {
            (None, Some(_)) => return Some("gap_opened"),
            (Some(_), None) => return Some("gap_closed"),
            (a, b) if a != b => return Some("gap_changed"),
            _ => {}
        }
        if self.state != old.state || self.severity != old.severity {
            return Some("state_changed");
        }
        if self.hardware != old.hardware || self.session != old.session || self.setup != old.setup {
            return Some("availability_changed");
        }
        if self.confidence != old.confidence || self.source != old.source {
            return Some("evidence_changed");
        }
        if self.suggestions != old.suggestions {
            return Some("suggestions_changed");
        }
        None
    }
}

struct Sample {
    generation: u64,
    taken: Instant,
    ts_ms: u64,
    resources: u64,
    conditions: u64,
    gaps: u64,
    signals: BTreeMap<String, Signal>,
}

fn observe(engine: &S2Engine, ring: TrustRing, read_only: bool, generation: u64) -> Sample {
    let policy = engine.policy();
    let permitted = |path: &str| {
        [PolicyVerb::Read, PolicyVerb::Stream]
            .into_iter()
            .all(|v| policy.check(path, v, ring, read_only).is_ok())
    };
    let (rows, power) = engine.catalog_sample(true, ring, read_only);
    let mut signals = BTreeMap::new();
    let suggestions = permitted("system.package.suggestion.inventory");
    let battery = permitted("system.power.battery") && permitted("system.power.battery.inventory");
    for row in rows {
        if !row.caller_permitted || !permitted(&row.namespace) {
            continue;
        }
        if row.namespace.starts_with("system.power.battery.") && !battery {
            continue;
        }
        let name = row.namespace.clone();
        let signal = Signal::resource(row, power.as_ref(), suggestions);
        signals.insert(name, signal);
    }
    // Only aggregate topology and binding states. Never retain a device name, serial,
    // session identity or a raw provider error in a sample.
    if let Some(s) = signals.get_mut("system.device.inventory")
        && s.state == "declared"
    {
        s.source = "device.inventory".into();
        match engine.adapter().devices() {
            Ok((devices, _)) if !devices.is_empty() => {
                let mut bound = 0;
                let mut degraded = 0;
                let mut unbound = 0;
                for d in devices {
                    match d.binding {
                        s2_spec::BindingState::bound => bound += 1,
                        s2_spec::BindingState::degraded => degraded += 1,
                        s2_spec::BindingState::unbound => unbound += 1,
                    }
                }
                s.state = format!("{bound} bound, {degraded} degraded, {unbound} unbound");
                s.confidence = "high".into();
            }
            Ok(_) => s.state = "empty_inventory".into(),
            Err(_) => s.state = "unavailable".into(),
        }
    }
    if let Some(s) = signals.get_mut("system.session.locked")
        && s.state == "declared"
        && permitted("system.session")
    {
        s.source = "session.locked".into();
        match engine
            .adapter()
            .session_overview()
            .ok()
            .and_then(|v| v.locked)
        {
            Some(locked) => {
                s.state = if locked { "locked" } else { "unlocked" }.into();
                s.confidence = "high".into();
            }
            None => s.state = "unknown".into(),
        }
    }
    let resources = signals.len() as u64;
    let gaps = signals.values().filter(|s| s.gap.is_some()).count() as u64;
    if battery
        && [
            "system.condition.inventory",
            "system.power.readiness",
            "system.thermal.readings",
            "system.power.source",
            "system.power.battery.state",
            "system.power.battery.present",
            "system.power.battery.charge",
            "system.power.history",
            "system.power.inhibitors",
            "system.compute.memory.inventory",
        ]
        .iter()
        .all(|p| permitted(p))
    {
        let adapter = engine.adapter().as_ref();
        let (r, _, signals_power) = crate::readiness::collect(adapter, &power.unwrap_or_default());
        let workload = r.workload.clone();
        let reason = r.workload_reason.clone();
        let conditions = crate::conditions::project(adapter, r, signals_power);
        if let Some(s) = signals.get_mut("system.power.readiness") {
            s.state = workload;
            s.source = "power.readiness".into();
            s.explanation = reason;
        }
        for c in conditions {
            let key = format!("system.condition[{}]", c.id);
            if permitted(&key) {
                signals.insert(
                    key,
                    Signal {
                        state: c.state,
                        severity: Some(c.severity),
                        confidence: c.confidence,
                        source: c.source,
                        explanation: c.evidence,
                        ..Signal::default()
                    },
                );
            }
        }
    }
    Sample {
        generation,
        taken: Instant::now(),
        ts_ms: crate::adapter::now_epoch_ms(),
        resources,
        gaps,
        conditions: signals.len() as u64 - resources,
        signals,
    }
}

impl Sample {
    fn change(
        &self,
        key: &str,
        kind: &str,
        old: Option<&Signal>,
        new: &Signal,
    ) -> CapabilityTransition {
        let explanation = if !new.explanation.is_empty() {
            new.explanation.clone()
        } else {
            match kind {
                "gap_closed" => "The previous gap is no longer reported.".into(),
                "suggestions_changed" => {
                    "The optional features suggested for this resource changed.".into()
                }
                "availability_changed" => "Hardware, session or setup evidence changed.".into(),
                "evidence_changed" => "The evidence source or confidence changed.".into(),
                _ => format!("Current observation is {}.", new.state),
            }
        };
        CapabilityTransition {
            id: key.into(),
            ts_ms: self.ts_ms,
            namespace: key.into(),
            event: kind.into(),
            previous: old.map(|v| v.state.clone()),
            current: new.state.clone(),
            previous_gap: old.and_then(|v| v.gap.clone()),
            previous_severity: old.and_then(|v| v.severity.clone()),
            previous_confidence: old.map(|v| v.confidence.clone()),
            previous_source: old.map(|v| v.source.clone()),
            previous_suggestion_ids: old.and_then(|v| v.suggestions.clone()),
            previous_hardware_present: old.and_then(|v| v.hardware),
            hardware_present: new.hardware,
            previous_session_available: old.and_then(|v| v.session),
            session_available: new.session,
            previous_setup_item_id: old.and_then(|v| v.setup.clone()),
            setup_item_id: new.setup.clone(),
            gap: new.gap.clone(),
            severity: new.severity.clone(),
            confidence: new.confidence.clone(),
            source: new.source.clone(),
            explanation,
            remediation: new.remediation.clone(),
            suggestion_ids: new.suggestions.clone(),
            resources: self.resources,
            conditions: self.conditions,
            gaps: self.gaps,
        }
    }
    fn ready(&self) -> CapabilityTransition {
        self.change(
            DOMAIN,
            "ready",
            None,
            &Signal {
                state: "watching".into(),
                source: "catalog".into(),
                confidence: "unknown".into(),
                explanation: format!(
                    "Baseline established for {} resources and {} conditions.",
                    self.resources, self.conditions
                ),
                ..Signal::default()
            },
        )
    }
}

struct Subscription {
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    ring: TrustRing,
    read_only: bool,
    generation: u64,
    identity: SnapshotIdentity,
    view: KeyedView<String, Signal>,
    selection: Selection<CapabilityTransition>,
    pending: VecDeque<S2StreamEvent>,
    seq: u64,
}

impl Subscription {
    fn authorize(&self) -> Result<(), S2Error> {
        self.engine
            .check_policy(DOMAIN, PolicyVerb::Stream, self.ring, self.read_only)?;
        if self.generation != self.engine.transition_samples.epoch() {
            return Err(S2Error::Adapter(
                "Policy changed. Reconnect to establish a fresh capability baseline.".into(),
            ));
        }
        Ok(())
    }
    async fn sample(&self) -> Result<Arc<Sample>, S2Error> {
        let (ring, read_only, generation) = (self.ring, self.read_only, self.generation);
        let index = 2 * ring as usize + usize::from(read_only);
        let mut slot = self.engine.transition_samples.slots[index]
            .clone()
            .lock_owned()
            .await;
        self.authorize()?;
        if let Some(sample) = slot.as_ref()
            && sample.generation == generation
            && sample.taken.elapsed() < Duration::from_secs(1)
        {
            return Ok(sample.clone());
        }
        let engine = self.engine.clone();
        tokio::task::spawn_blocking(move || {
            let sample = Arc::new(observe(&engine, ring, read_only, generation));
            *slot = Some(sample.clone());
            sample
        })
        .await
        .map_err(|e| S2Error::Adapter(format!("Capability observation failed: {e}")))
    }
    async fn next(&mut self) -> Result<Option<S2StreamEvent>, S2Error> {
        loop {
            if self.spec.take.is_some_and(|n| self.seq >= n as u64) {
                return Ok(None);
            }
            self.authorize()?;
            if let Some(mut item) = self.pending.pop_front() {
                self.seq += 1;
                item.seq = self.seq;
                return Ok(Some(item));
            }
            if self.view.has_baseline() {
                tokio::time::sleep(self.spec.interval.max(MIN_INTERVAL)).await;
            }
            let sample = self.sample().await?;
            self.authorize()?;
            let initial = !self.view.has_baseline();
            let snapshot = self.identity.assert_complete(
                sample
                    .signals
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                None,
            );
            let Some(change) = self
                .view
                .refresh(snapshot)
                .map_err(|e| S2Error::Adapter(e.to_string()))?
            else {
                continue;
            };
            let rows = match change {
                KeyedChange::Baseline(_) if !self.spec.no_initial => vec![sample.ready()],
                KeyedChange::Baseline(_) => continue,
                KeyedChange::Batch(batch) => batch
                    .into_iter()
                    .filter_map(|delta| {
                        // A withdrawn permission or a newly visible resource never exposes an old value.
                        let Delta::Modified {
                            before: (_, old),
                            after: (key, current),
                        } = delta
                        else {
                            return None;
                        };
                        Some(sample.change(&key, current.difference(&old)?, Some(&old), &current))
                    })
                    .collect(),
            };
            for r in rows {
                let Some((key, row)) = self.selection.event(&r)? else {
                    continue;
                };
                let mut fields = Vec::new();
                if !initial {
                    for (key, changed) in [
                        ("current", r.previous.as_ref() != Some(&r.current)),
                        ("gap", r.previous_gap != r.gap),
                        ("severity", r.previous_severity != r.severity),
                        (
                            "confidence",
                            r.previous_confidence.as_ref() != Some(&r.confidence),
                        ),
                        ("source", r.previous_source.as_ref() != Some(&r.source)),
                        (
                            "suggestion_ids",
                            r.previous_suggestion_ids != r.suggestion_ids,
                        ),
                        (
                            "hardware_present",
                            r.previous_hardware_present != r.hardware_present,
                        ),
                        (
                            "session_available",
                            r.previous_session_available != r.session_available,
                        ),
                        ("setup_item_id", r.previous_setup_item_id != r.setup_item_id),
                    ] {
                        if changed {
                            fields.push(key.to_owned());
                        }
                    }
                }
                self.pending.push_back(S2StreamEvent {
                    seq: 0,
                    timestamp_ms: sample.ts_ms,
                    domain: DOMAIN.into(),
                    event: if initial {
                        StreamEventKind::snapshot
                    } else {
                        StreamEventKind::changed
                    },
                    changed_fields: fields,
                    key,
                    row,
                });
            }
        }
    }
}

pub(super) fn subscribe(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    ring: TrustRing,
    read_only: bool,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let deadline = spec.within.map(|d| Instant::now() + d);
    let generation = engine.transition_samples.epoch();
    let selection = match Selection::new(&spec.wire_query) {
        Ok(p) => p,
        Err(e) => return Box::pin(stream::once(async move { Err(e) })),
    };
    let state = Subscription {
        engine,
        spec,
        ring,
        read_only,
        generation,
        identity: SnapshotIdentity::new(0, generation),
        view: KeyedView::new(5000),
        selection,
        pending: VecDeque::new(),
        seq: 0,
    };
    Box::pin(stream::try_unfold(state, move |mut sub| async move {
        let result = if let Some(until) = deadline {
            if Instant::now() >= until {
                return Ok(None);
            }
            tokio::time::timeout_at(until, sub.next())
                .await
                .unwrap_or(Ok(None))
        } else {
            sub.next().await
        };
        Ok(result?.map(|event| (event, sub)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AdapterInfo, ComputeAdapter, DesktopAdapter, DeviceAdapter, FixtureAdapter, HostAdapter,
        HostFacts, MetaAdapter, NetworkAdapter, PackagesAdapter, PowerAdapter, RuntimeAdapter,
        S2Command, StorageAdapter, parse_command_str,
    };
    use futures_util::StreamExt;
    use s2_spec::{NamespaceDescriptor, NamespaceRule};

    struct SwitchingPower(AtomicU64);
    impl HostAdapter for SwitchingPower {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }
    }

    impl ComputeAdapter for SwitchingPower {
        fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for SwitchingPower {
        fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for SwitchingPower {
        fn devices(
            &self,
        ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for SwitchingPower {
        fn services(
            &self,
            point_key: Option<&str>,
        ) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }

        fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<crate::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for SwitchingPower {
        fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for SwitchingPower {
        fn power_telemetry(&self) -> Result<Vec<PowerTelemetry>, S2Error> {
            let mut t = FixtureAdapter.power_telemetry()?.remove(0);
            let inserted = self.0.fetch_add(1, Ordering::Relaxed) > 0;
            t.source = Some(if inserted { "battery" } else { "external" }.into());
            t.external_online = Some(!inserted);
            t.battery_present = inserted.then_some(true);
            t.battery_state = inserted.then(|| "discharging".into());
            t.battery_percent = inserted.then_some(33.);
            Ok(vec![t])
        }
    }

    impl PackagesAdapter for SwitchingPower {}

    impl DesktopAdapter for SwitchingPower {}

    impl MetaAdapter for SwitchingPower {
        fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }

        fn namespace_capabilities(&self) -> Vec<NamespaceDescriptor> {
            FixtureAdapter.namespace_capabilities()
        }
    }

    #[cfg(feature = "media")]
    impl crate::adapter::MediaAdapter for SwitchingPower {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    fn watch(text: &str) -> WatchSpec {
        let S2Command::Watch(spec) = parse_command_str(text).unwrap() else {
            panic!()
        };
        spec
    }

    #[test]
    fn semantic_edges_exclude_noise_and_keep_unknown_distinct() {
        let mut s = Signal {
            state: "unknown".into(),
            gap: Some("presence_unknown".into()),
            ..Default::default()
        };
        let previous = s.clone();
        s.explanation = "different percent".into();
        assert_eq!(s.difference(&previous), None);
        s.state = "present".into();
        s.gap = None;
        assert_eq!(s.difference(&previous), Some("gap_closed"));
        assert_eq!(previous.difference(&s), Some("gap_opened"));
        let mut next = s.clone();
        next.state = "absent".into();
        assert_eq!(next.difference(&s), Some("state_changed"));
        next = s.clone();
        next.suggestions = Some("optional".into());
        assert_eq!(next.difference(&s), Some("suggestions_changed"));
        next = s.clone();
        next.session = Some(true);
        assert_eq!(next.difference(&s), Some("availability_changed"));
        next = s.clone();
        next.confidence = "high".into();
        assert_eq!(next.difference(&s), Some("evidence_changed"));
    }

    #[tokio::test]
    async fn transition_subscription_filters_after_diff_and_shares_work() {
        let adapter = Arc::new(SwitchingPower(AtomicU64::new(0)));
        let engine = Arc::new(S2Engine::isolated(adapter.clone()));
        let mut a = engine.watch(watch("watch capability.transitions take 1 within 5s"));
        let mut b=engine.watch(watch("watch system.capability.transitions where namespace=system.power.battery.present select event,previous,current every 2s take 1 within 8s changes_only"));
        assert_eq!(adapter.0.load(Ordering::Relaxed), 0);
        let ready = a.next().await.unwrap().unwrap();
        assert_eq!(ready.row["event"], "ready");
        assert!(ready.row["resources"].as_u64().unwrap() > 100);
        assert_eq!(ready.row["conditions"], 10);
        assert!(a.next().await.is_none());
        let ev = b.next().await.unwrap().unwrap();
        assert_eq!(ev.key, "system.power.battery.present");
        assert_eq!(ev.seq, 1);
        assert_eq!(
            ev.row,
            serde_json::json!({"event":"gap_closed","previous":"unresolved","current":"present"})
        );
        assert!(b.next().await.is_none());
        assert_eq!(adapter.0.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn stream_permissions_are_scoped_and_rechecked() {
        let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
        let spec = watch("watch capability.transitions within 2s");
        let local = observe(&engine, TrustRing::Local, false, 0);
        let mesh = observe(&engine, TrustRing::Mesh, true, 0);
        assert!(
            local
                .signals
                .contains_key("system.audio.recording.inventory")
        );
        assert!(
            !mesh
                .signals
                .contains_key("system.audio.recording.inventory")
        );
        assert!(!mesh.signals.contains_key("system.display.capture"));
        assert!(mesh.conditions > 0);
        let mut feed = engine.watch_for_caller(spec.clone(), TrustRing::Mesh, true);
        assert_eq!(
            feed.next().await.unwrap().unwrap().row["resources"],
            mesh.resources
        );
        let mut p = engine.policy();
        p.overrides.insert(
            "system.power.battery".into(),
            NamespaceRule {
                read: Some(TrustRing::Local),
                ..Default::default()
            },
        );
        engine.set_policy(p.clone());
        assert!(feed.next().await.unwrap().is_err());
        let filtered = observe(&engine, TrustRing::Mesh, true, 1);
        assert_eq!(filtered.conditions, 0);
        assert!(
            !filtered
                .signals
                .contains_key("system.power.battery.present")
        );
        p.overrides.insert(
            "system.capability.inventory".into(),
            NamespaceRule {
                read: Some(TrustRing::Local),
                ..Default::default()
            },
        );
        engine.set_policy(p);
        assert!(matches!(
            engine
                .watch_for_caller(spec, TrustRing::Mesh, true)
                .next()
                .await
                .unwrap(),
            Err(S2Error::PolicyDenied(_))
        ));
    }

    #[tokio::test]
    async fn quiet_stream_expires_without_synthetic_changes() {
        let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
        let mut feed = engine.watch(watch(
            "watch capability.transitions within 150ms changes_only",
        ));
        assert!(feed.next().await.is_none());
    }
}

#[derive(linqr::Queryable, Clone)]
struct WindowArrival {
    matched: bool,
}

pub(super) const WINDOW_CAP: usize = 5000;

/// Rate counts apply after policy, filtering and reconciliation. Timing is
/// observation time, so backdated OS payloads cannot reorder the feed.
pub(super) fn rate(
    input: crate::watch::WatchStream,
    duration: Duration,
    at_least: usize,
    take: Option<usize>,
) -> crate::watch::WatchStream {
    use futures_util::StreamExt;
    use linqr::prelude::{LinqSource, Timestamp};
    use linqr_stream::{Feed, TimedInput};
    let (tx, rx) = tokio::sync::mpsc::channel::<TimedInput<WindowArrival>>(2);
    let timed = stream::unfold(rx, |mut rx| async move { Some((rx.recv().await?, rx)) });
    let counts = Box::pin(
        Feed::new(timed)
            .window(duration, WINDOW_CAP)
            .query(|r| r.matched)
            .count(),
    );
    let origin = Instant::now();
    let state = (input, counts, tx, 0i64, 0usize);
    Box::pin(stream::try_unfold(
        state,
        move |(mut input, mut counts, tx, mut last, mut seq)| async move {
            if take.is_some_and(|n| seq >= n) {
                return Ok(None);
            }
            while let Some(event) = input.next().await {
                let mut event = event?;
                if matches!(
                    event.event,
                    StreamEventKind::snapshot | StreamEventKind::removed
                ) {
                    continue;
                }
                // A completed tick seals its timestamp. Preserve distinct arrivals
                // even when two records are drained in the same microsecond.
                last = (origin.elapsed().as_micros() as i64).max(last + 1);
                let at = Timestamp::from_micros(last);
                let closed = || S2Error::Adapter("Temporal feed closed".into());
                tx.try_send(TimedInput::arrival(at, WindowArrival { matched: true }))
                    .map_err(|_| closed())?;
                tx.try_send(TimedInput::tick(at)).map_err(|_| closed())?;
                let count =
                    counts
                        .next()
                        .await
                        .ok_or_else(closed)?
                        .map_err(|e| S2Error::Query {
                            domain: event.domain.clone(),
                            message: e.to_string(),
                            hint: "Reduce the window or narrow the filter.".into(),
                        })?;
                if count.count >= at_least {
                    seq += 1;
                    event.seq = seq as u64;
                    return Ok(Some((event, (input, counts, tx, last, seq))));
                }
            }
            Ok(None)
        },
    ))
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use futures_util::StreamExt;
    use linqr::prelude::{LinqSource, Timestamp};
    use linqr_stream::{Feed, TimeWindowError, TimedInput};

    fn restart(us: i64) -> TimedInput<WindowArrival> {
        TimedInput::arrival(Timestamp::from_micros(us), WindowArrival { matched: true })
    }
    fn tick(us: i64) -> TimedInput<WindowArrival> {
        TimedInput::tick(Timestamp::from_micros(us))
    }

    #[tokio::test]
    async fn flapping_window_triggers_on_third_restart_and_expires_after_window() {
        let mut counts = Feed::replay([
            restart(0),
            tick(0),
            restart(1),
            tick(1),
            restart(2),
            tick(2),
            tick(10),
            tick(12),
        ])
        .window(Duration::from_micros(10), 3)
        .query(|r| r.matched)
        .count();
        let mut observed = Vec::new();
        while let Some(n) = counts.next().await {
            observed.push(n.unwrap().count);
        }
        assert_eq!(observed, [1, 2, 3, 2, 0]);
        let spec = crate::parse_command_str("watch events window 10m at_least 3 take 1").unwrap();
        assert!(matches!(
            spec,
            crate::S2Command::Watch(WatchSpec {
                temporal: Some(crate::watch::Temporal::Rate { at_least: 3, .. }),
                take: Some(1),
                ..
            })
        ));
    }

    #[tokio::test]
    async fn window_live_applies_take_after_threshold() {
        let events = stream::iter((1..=5).map(|i| {
            Ok(S2StreamEvent {
                seq: i,
                timestamp_ms: i,
                domain: "system.events".into(),
                event: StreamEventKind::added,
                key: i.to_string(),
                row: serde_json::json!({"event":"restart"}),
                changed_fields: vec![],
            })
        }));
        let mut alerts = rate(Box::pin(events), Duration::from_secs(600), 3, Some(1));
        let alert = alerts.next().await.unwrap().unwrap();
        assert_eq!(alert.key, "3");
        assert_eq!(alert.seq, 1);
        assert!(alerts.next().await.is_none());
    }

    #[tokio::test]
    async fn window_enforces_bounded_capacity() {
        let mut counts = Feed::replay([restart(1), restart(1), restart(1), tick(1)])
            .window(Duration::from_secs(60), 2)
            .query(|r| r.matched)
            .count();
        assert!(matches!(
            counts.next().await,
            Some(Err(TimeWindowError::CapacityExceeded { .. }))
        ));
        assert!(crate::parse_command_str("watch events window 1s at_least 5001").is_err());
    }
}
