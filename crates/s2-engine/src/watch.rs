use crate::adapter::S2Error;
use crate::codec::S2OutputFormat;
use crate::display::{DisplayCaptureSubscription, DisplayStreamPacket};
use crate::dsp::AnalyzedTapSubscription;
use crate::S2Engine;
use futures_core::Stream;
use futures_util::{StreamExt, stream};
use linqr::entity::Queryable;
use linqr_stream::Feed;
use linqr_wire::{WireError, WireExecError, WireLimits, WireQuery};
use s2_spec::{
    AudioDirection, AudioSpectrumFrame, CanonicalDomain, DisplayCaptureOptions,
    DisplayPreviewFrame, NamespaceKind, S2StreamEvent, SpectrumOptions, StreamEventKind,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const WATCH_LIMITS: WireLimits = WireLimits {
    default_take: 5_000,
    max_take: 5_000,
};

pub fn default_watch_interval() -> Duration {
    Duration::from_millis(500)
}

pub fn default_spectrum_interval() -> Duration {
    Duration::from_millis(33)
}

pub fn default_display_watch_interval() -> Duration {
    Duration::from_millis(500)
}

pub(crate) mod serde_domain {
    use super::*;

    pub fn serialize<S: Serializer>(domain: &CanonicalDomain, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(domain.name())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<CanonicalDomain, D::Error> {
        let raw = String::deserialize(de)?;
        CanonicalDomain::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown canonical domain `{raw}`")))
    }
}

mod duration_ms {
    use super::*;

    pub fn serialize<S: Serializer>(dur: &Duration, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_u64(dur.as_millis().min(u64::MAX as u128) as u64)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Duration, D::Error> {
        let ms = u64::deserialize(de)?;
        Ok(Duration::from_millis(ms))
    }
}

mod opt_duration_ms {
    use super::*;

    pub fn serialize<S: Serializer>(dur: &Option<Duration>, ser: S) -> Result<S::Ok, S::Error> {
        match dur {
            Some(d) => ser.serialize_some(&(d.as_millis().min(u64::MAX as u128) as u64)),
            None => ser.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Duration>, D::Error> {
        let ms = Option::<u64>::deserialize(de)?;
        Ok(ms.map(Duration::from_millis))
    }
}

/// Target audio device/direction and FFT options for `watch audio.spectrum` streams.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpectrumWatchTarget {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub device_key: Option<String>,
    pub direction: AudioDirection,
    #[serde(default)]
    pub options: SpectrumOptions,
}

impl SpectrumWatchTarget {
    /// Returns the canonical policy namespace evaluated for this spectrum stream target.
    pub fn policy_namespace(&self) -> String {
        match (&self.device_key, self.direction) {
            (Some(id), AudioDirection::Playback) => {
                format!("system.audio.devices.playback/{id}.spectrum")
            }
            (Some(id), AudioDirection::Recording) => {
                format!("system.audio.devices.recording/{id}.spectrum")
            }
            (None, AudioDirection::Recording) => "system.audio.devices.recording".into(),
            (None, AudioDirection::Playback) => "system.audio.spectrum".into(),
        }
    }
}

/// Target monitor and capture options for `watch display.screenshot` / `watch display.preview` streams.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayWatchTarget {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub monitor_key: Option<String>,
    #[serde(default)]
    pub is_preview: bool,
    #[serde(default = "DisplayCaptureOptions::stream_default")]
    pub options: DisplayCaptureOptions,
}

impl DisplayWatchTarget {
    /// Returns the canonical policy namespace evaluated for this display stream target.
    pub fn policy_namespace(&self) -> String {
        match (&self.monitor_key, self.is_preview) {
            (Some(id), false) => format!("system.display.monitors/{id}.screenshot"),
            (Some(id), true) => format!("system.display.monitors/{id}.preview"),
            (None, false) => "system.display.screenshot".into(),
            (None, true) => "system.display.preview".into(),
        }
    }
}

/// Declarative reactive stream specification parsed from `s2 [this] watch <domain> ...`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WatchSpec {
    #[serde(with = "serde_domain")]
    pub domain: CanonicalDomain,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub point_key: Option<String>,
    #[serde(default)]
    pub wire_query: WireQuery,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub take: Option<usize>,
    #[serde(with = "opt_duration_ms", skip_serializing_if = "Option::is_none", default)]
    pub within: Option<Duration>,
    #[serde(with = "duration_ms", default = "default_watch_interval")]
    pub interval: Duration,
    #[serde(default)]
    pub no_initial: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub spectrum: Option<SpectrumWatchTarget>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub display: Option<DisplayWatchTarget>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub output_format: Option<S2OutputFormat>,
}

impl WatchSpec {
    pub fn new(domain: CanonicalDomain) -> Self {
        Self {
            domain,
            point_key: None,
            wire_query: WireQuery::default(),
            take: None,
            within: None,
            interval: default_watch_interval(),
            no_initial: false,
            spectrum: None,
            display: None,
            output_format: None,
        }
    }

    pub fn for_spectrum(target: SpectrumWatchTarget) -> Self {
        Self {
            domain: CanonicalDomain::Capabilities,
            point_key: None,
            wire_query: WireQuery::default(),
            take: None,
            within: None,
            interval: default_spectrum_interval(),
            no_initial: false,
            spectrum: Some(target),
            display: None,
            output_format: None,
        }
    }

    pub fn for_display(target: DisplayWatchTarget) -> Self {
        Self {
            domain: CanonicalDomain::Capabilities,
            point_key: None,
            wire_query: WireQuery::default(),
            take: None,
            within: None,
            interval: default_display_watch_interval(),
            no_initial: false,
            spectrum: None,
            display: Some(target),
            output_format: None,
        }
    }
}

struct WatchState {
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    seq: u64,
    emitted: usize,
    initialized: bool,
    prev_rows: HashMap<String, Value>,
    pending: VecDeque<S2StreamEvent>,
    deadline: Option<tokio::time::Instant>,
    done: bool,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

fn extract_row_key(row: &Value) -> String {
    match row.get("id").or_else(|| row.get("namespace")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn diff_changed_fields(old: &Value, new: &Value) -> Vec<String> {
    let (Some(old_obj), Some(new_obj)) = (old.as_object(), new.as_object()) else {
        return if old != new {
            vec!["value".to_owned()]
        } else {
            Vec::new()
        };
    };
    let mut changed = Vec::new();
    for (k, new_val) in new_obj {
        if old_obj.get(k) != Some(new_val) {
            changed.push(k.clone());
        }
    }
    for k in old_obj.keys() {
        if !new_obj.contains_key(k) {
            changed.push(k.clone());
        }
    }
    changed.sort();
    changed
}

fn map_wire_exec_err<E: std::fmt::Display>(domain: &str, err: WireExecError<E>) -> S2Error {
    match err {
        WireExecError::Wire(we) => {
            let hint = match &we {
                WireError::UnknownField(_) => {
                    format!("Run `s2 describe {domain}` to see all valid fields.")
                }
                _ => format!("Check filter operators and value types via `s2 describe {domain}`."),
            };
            S2Error::Query {
                domain: domain.to_owned(),
                message: we.to_string(),
                hint,
            }
        }
        WireExecError::Source(se) => S2Error::Query {
            domain: domain.to_owned(),
            message: se.to_string(),
            hint: "Live watch streams support filters and select projections (without orderby or group_by)."
                .into(),
        },
    }
}

/// Evaluates a single domain snapshot through `linqr_stream::Feed::replay` + `WireQuery`.
async fn eval_feed_snapshot<T>(
    rows: Vec<T>,
    query: &WireQuery,
    domain: &str,
) -> Result<Vec<(String, Value)>, S2Error>
where
    T: Queryable + Send + 'static,
{
    let mut effective = WireQuery {
        filter: query.filter.clone(),
        select: query.select.clone(),
        ..WireQuery::default()
    };

    let key_col = if T::schema().columns.iter().any(|c| c.path == ["id"]) {
        "id"
    } else {
        "namespace"
    };
    let mut injected_key = false;
    if let Some(ref mut sel) = effective.select
        && !sel.iter().any(|f| f == key_col)
    {
        sel.push(key_col.to_owned());
        injected_key = true;
    }

    let values = effective
        .execute_async(Feed::replay(rows), None, WATCH_LIMITS)
        .await
        .map_err(|e| map_wire_exec_err(domain, e))?;

    let mut keyed = Vec::with_capacity(values.len());
    for mut val in values {
        let key = extract_row_key(&val);
        if injected_key
            && let Some(obj) = val.as_object_mut()
        {
            obj.remove(key_col);
        }
        keyed.push((key, val));
    }
    Ok(keyed)
}

async fn fetch_and_eval_tick(
    engine: &Arc<S2Engine>,
    spec: &WatchSpec,
) -> Result<Vec<(String, Value)>, S2Error> {
    let adapter = Arc::clone(engine.adapter());
    let domain = spec.domain;
    let point_key = spec.point_key.clone();
    let domain_name = domain.name();

    match domain {
        CanonicalDomain::Lan => {
            let fleet = Arc::clone(engine.fleet());
            let rows = tokio::task::spawn_blocking(move || fleet.discover_cards())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Services => {
            let rows = tokio::task::spawn_blocking(move || adapter.services(point_key.as_deref()))
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            eval_feed_snapshot(rows, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Processes => {
            let rows = tokio::task::spawn_blocking(move || adapter.processes())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                let target_pid = k.parse::<u64>().ok();
                rows.into_iter()
                    .filter(|r| target_pid.is_some_and(|pid| r.id == pid))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Sockets => {
            let rows = tokio::task::spawn_blocking(move || adapter.sockets())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Memory => {
            let rows = tokio::task::spawn_blocking(move || adapter.memory_pools())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Storage => {
            let rows = tokio::task::spawn_blocking(move || adapter.storage_volumes())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                let norm = k.trim_end_matches(['\\', ':']);
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(norm) || r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Devices => {
            let (rows, _) = tokio::task::spawn_blocking(move || adapter.devices())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Metrics => {
            let rows = tokio::task::spawn_blocking(move || adapter.metrics())
                .await
                .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))??;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.id.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::Capabilities => {
            let policy = engine.policy();
            let rows: Vec<s2_spec::NamespaceCapabilityRow> = tokio::task::spawn_blocking(move || {
                adapter
                    .namespace_capabilities()
                    .iter()
                    .map(|desc| {
                        let mut row = desc.to_capability_row();
                        if row.exposure.is_empty() {
                            row.exposure = policy.effective_exposure_summary(
                                &desc.namespace,
                                desc.access,
                                desc.kind == NamespaceKind::Stream,
                                false,
                            );
                        }
                        row
                    })
                    .collect()
            })
            .await
            .map_err(|e| S2Error::Adapter(format!("watch task join error: {e}")))?;
            let filtered = if let Some(ref k) = point_key {
                rows.into_iter()
                    .filter(|r| r.namespace.eq_ignore_ascii_case(k))
                    .collect()
            } else {
                rows
            };
            eval_feed_snapshot(filtered, &spec.wire_query, domain_name).await
        }
        CanonicalDomain::This | CanonicalDomain::Card | CanonicalDomain::Doctor => Err(S2Error::Query {
            domain: domain_name.to_owned(),
            message: format!("domain `{domain_name}` does not support reactive watch streams"),
            hint: "Watchable domains: lan, services, processes, sockets, memory, storage, devices, metrics."
                .into(),
        }),
    }
}

fn project_spectrum_frame(
    frame: &AudioSpectrumFrame,
    wire_query: &WireQuery,
) -> Result<Option<Value>, S2Error> {
    if wire_query.filter.is_some() {
        let filter_query = WireQuery {
            filter: wire_query.filter.clone(),
            ..WireQuery::default()
        };
        let scalar = vec![frame.to_scalar()];
        let matched = filter_query
            .execute_sync(&scalar, None, WATCH_LIMITS)
            .map_err(|e| map_wire_exec_err("system.audio.spectrum", e))?;
        if matched.is_empty() {
            return Ok(None);
        }
    }

    let mut val = serde_json::to_value(frame)
        .map_err(|e| S2Error::Adapter(format!("failed to serialize spectrum frame: {e}")))?;

    if let Some(ref select_fields) = wire_query.select
        && let Some(obj) = val.as_object_mut()
    {
        let mut projected = serde_json::Map::with_capacity(select_fields.len());
        for field in select_fields {
            if let Some(v) = obj.get(field) {
                projected.insert(field.clone(), v.clone());
            }
        }
        val = Value::Object(projected);
    }

    Ok(Some(val))
}

struct SpectrumWatchState {
    sub: Option<AnalyzedTapSubscription>,
    options: SpectrumOptions,
    spec: WatchSpec,
    seq: u64,
    emitted: usize,
    last_emit: Option<tokio::time::Instant>,
    deadline: Option<tokio::time::Instant>,
    pending_err: Option<S2Error>,
    done: bool,
}

/// Starts a demand-activated FFT audio spectrum stream backed by [`crate::dsp::AudioTapHub`].
///
/// Uses the hub's shared upstream FFT analyzer so concurrent subscribers requesting different
/// `(layout, bins)` and `LinqR` filters pay O(1) FFT cost.
pub fn stream_audio_spectrum(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let target = match spec.spectrum.clone() {
        Some(t) => t,
        None => {
            return Box::pin(stream::once(async {
                Err(S2Error::Parse {
                    message: "missing audio spectrum target in watch specification".into(),
                    hint: "Try `s2 watch audio.spectrum bins=24 layout=mono`.".into(),
                })
            }));
        }
    };

    let (sub, pending_err) = match engine.audio_tap_hub().subscribe_analyzed(
        engine.adapter(),
        target.device_key.as_deref(),
        target.direction,
    ) {
        Ok(s) => (Some(s), None),
        Err(e) => (None, Some(e)),
    };

    let init = SpectrumWatchState {
        sub,
        options: target.options,
        spec,
        seq: 0,
        emitted: 0,
        last_emit: None,
        deadline,
        pending_err,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        if let Some(err) = st.pending_err.take() {
            st.done = true;
            return Some((Err(err), st));
        }

        let cadence = st.spec.interval.max(Duration::from_millis(5));

        loop {
            if st.spec.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            let sub = st.sub.as_mut()?;

            let recv_outcome = if let Some(dl) = st.deadline {
                match tokio::time::timeout_at(dl, sub.rx.recv()).await {
                    Ok(res) => res,
                    Err(_) => return None,
                }
            } else {
                sub.rx.recv().await
            };

            let analyzed = match recv_outcome {
                Ok(a) => a,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            };

            let now = tokio::time::Instant::now();
            if let Some(prev) = st.last_emit
                && now.duration_since(prev) < cadence
            {
                continue;
            }

            let frame = analyzed.project(st.options);

            let row = match project_spectrum_frame(&frame, &st.spec.wire_query) {
                Ok(Some(v)) => v,
                Ok(None) => continue,
                Err(e) => {
                    st.done = true;
                    st.sub = None;
                    return Some((Err(e), st));
                }
            };

            st.last_emit = Some(now);
            st.seq += 1;
            st.emitted += 1;
            let event = if st.seq == 1 {
                StreamEventKind::snapshot
            } else {
                StreamEventKind::changed
            };
            let ev = S2StreamEvent {
                seq: st.seq,
                timestamp_ms: frame.ts_ms,
                domain: "system.audio.spectrum".to_owned(),
                event,
                key: frame.device_id,
                changed_fields: Vec::new(),
                row,
            };
            return Some((Ok(ev), st));
        }
    }))
}

fn matches_display_filter(
    frame: &DisplayPreviewFrame,
    wire_query: &WireQuery,
) -> Result<bool, S2Error> {
    if wire_query.filter.is_none() {
        return Ok(true);
    }
    let filter_query = WireQuery {
        filter: wire_query.filter.clone(),
        ..WireQuery::default()
    };
    let scalar = vec![frame.to_scalar()];
    let matched = filter_query
        .execute_sync(&scalar, None, WATCH_LIMITS)
        .map_err(|e| map_wire_exec_err("system.display.screenshot", e))?;
    Ok(!matched.is_empty())
}

fn serialize_display_packet(
    packet: &DisplayStreamPacket,
    wire_query: &WireQuery,
) -> Result<Value, S2Error> {
    let needs_b64 = wire_query
        .select
        .as_ref()
        .is_none_or(|fields| fields.iter().any(|f| f == "data_b64"));

    let mut val = if needs_b64 {
        let with_b64 = packet.frame_with_b64();
        serde_json::to_value(&with_b64)
    } else {
        serde_json::to_value(&packet.frame)
    }
    .map_err(|e| S2Error::Adapter(format!("failed to serialize display frame: {e}")))?;

    if let Some(ref select_fields) = wire_query.select
        && let Some(obj) = val.as_object_mut()
    {
        let mut projected = serde_json::Map::with_capacity(select_fields.len());
        for field in select_fields {
            if let Some(v) = obj.get(field) {
                projected.insert(field.clone(), v.clone());
            }
        }
        val = Value::Object(projected);
    }

    Ok(val)
}

struct DisplayRawWatchState {
    sub: Option<DisplayCaptureSubscription>,
    spec: WatchSpec,
    seen: u64,
    emitted: usize,
    deadline: Option<tokio::time::Instant>,
    pending_err: Option<S2Error>,
    done: bool,
}

/// Starts a demand-activated raw display stream backed by [`crate::display::DisplayCaptureHub`].
///
/// Emits [`DisplayStreamPacket`] with full LinqR `where` filtering, `take`, `within`,
/// `changes_only`, and **zero Base64 encoding** — ideal for `multipart/x-mixed-replace`
/// and binary frame streaming.
pub fn stream_display_raw(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<DisplayStreamPacket, S2Error>> + Send>> {
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let target = match spec.display.clone() {
        Some(t) => t,
        None => {
            return Box::pin(stream::once(async {
                Err(S2Error::Parse {
                    message: "missing display target in watch specification".into(),
                    hint: "Try `s2 watch display.screenshot width=256 mode=rgb every 500ms`.".into(),
                })
            }));
        }
    };

    let prefer_jpeg = spec.output_format.is_some_and(S2OutputFormat::prefers_jpeg);
    let (sub, pending_err) = match engine.display_capture_hub().subscribe(
        engine.adapter(),
        target.monitor_key.as_deref(),
        target.options,
        prefer_jpeg,
        spec.interval,
    ) {
        Ok(s) => (Some(s), None),
        Err(e) => (None, Some(e)),
    };

    let init = DisplayRawWatchState {
        sub,
        spec,
        seen: 0,
        emitted: 0,
        deadline,
        pending_err,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        if let Some(err) = st.pending_err.take() {
            st.done = true;
            return Some((Err(err), st));
        }

        loop {
            if st.spec.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            let sub = st.sub.as_mut()?;
            let recv_outcome = if let Some(dl) = st.deadline {
                match tokio::time::timeout_at(dl, sub.rx.recv()).await {
                    Ok(res) => res,
                    Err(_) => return None,
                }
            } else {
                sub.rx.recv().await
            };

            let item = match recv_outcome {
                Ok(it) => it,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            };

            let packet = match item.as_ref() {
                Ok(pkt) => pkt.clone(),
                Err(e) => {
                    st.done = true;
                    st.sub = None;
                    return Some((Err(e.clone()), st));
                }
            };

            st.seen += 1;
            if st.spec.no_initial && st.seen == 1 {
                continue;
            }

            match matches_display_filter(&packet.frame, &st.spec.wire_query) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    st.done = true;
                    st.sub = None;
                    return Some((Err(e), st));
                }
            }

            st.emitted += 1;
            return Some((Ok(packet), st));
        }
    }))
}

/// Starts a reactive display capture stream with motion, changed percentage, luma,
/// dominant color, encoder metadata, and lazy base64 payloads (`system.display.screenshot` / `preview`).
pub fn stream_display_screenshot(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let wire_query = spec.wire_query.clone();
    let raw_stream = stream_display_raw(engine, spec);

    Box::pin(stream::unfold(
        (raw_stream, wire_query, 0u64),
        |(mut raw_stream, wire_query, mut seq)| async move {
            let item = raw_stream.next().await?;
            match item {
                Err(e) => Some((Err(e), (raw_stream, wire_query, seq))),
                Ok(packet) => {
                    let row = match serialize_display_packet(&packet, &wire_query) {
                        Ok(v) => v,
                        Err(e) => return Some((Err(e), (raw_stream, wire_query, seq))),
                    };
                    seq += 1;
                    let event = if seq == 1 {
                        StreamEventKind::snapshot
                    } else {
                        StreamEventKind::changed
                    };
                    let ev = S2StreamEvent {
                        seq,
                        timestamp_ms: packet.frame.ts_ms,
                        domain: "system.display.screenshot".to_owned(),
                        event,
                        key: packet.frame.monitor_id,
                        changed_fields: Vec::new(),
                        row,
                    };
                    Some((Ok(ev), (raw_stream, wire_query, seq)))
                }
            }
        },
    ))
}

/// Starts a reactive stream over `spec.domain`, filtering each snapshot through `linqr_stream::Feed`
/// and diffing keyed rows across ticks to emit `snapshot`, `added`, `changed`, and `removed` events.
pub fn stream_watch(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    if spec.spectrum.is_some() {
        return stream_audio_spectrum(engine, spec);
    }
    if spec.display.is_some() {
        return stream_display_screenshot(engine, spec);
    }
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let init = WatchState {
        engine,
        spec,
        seq: 0,
        emitted: 0,
        initialized: false,
        prev_rows: HashMap::new(),
        pending: VecDeque::new(),
        deadline,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        if let Some(ev) = st.pending.pop_front() {
            return Some((Ok(ev), st));
        }

        loop {
            if st.spec.take.is_some_and(|max| st.emitted >= max) {
                return None;
            }
            if let Some(dl) = st.deadline
                && tokio::time::Instant::now() >= dl
            {
                return None;
            }

            if st.initialized {
                let mut wait_dur = st.spec.interval.max(Duration::from_millis(10));
                if let Some(dl) = st.deadline {
                    let now = tokio::time::Instant::now();
                    if now >= dl {
                        return None;
                    }
                    wait_dur = wait_dur.min(dl.saturating_duration_since(now));
                }

                if st.spec.domain == CanonicalDomain::Services {
                    let adapter = Arc::clone(st.engine.adapter());
                    let _ = tokio::task::spawn_blocking(move || adapter.wait_service_event(wait_dur))
                        .await;
                } else {
                    tokio::time::sleep(wait_dur).await;
                }

                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }
            }

            let pairs = match fetch_and_eval_tick(&st.engine, &st.spec).await {
                Ok(p) => p,
                Err(e) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
            };

            let ts = now_epoch_ms();
            let domain_str = st.spec.domain.name().to_owned();
            let mut next_map = HashMap::with_capacity(pairs.len());

            if !st.initialized {
                st.initialized = true;
                for (key, row) in pairs {
                    next_map.insert(key.clone(), row.clone());
                    if st.spec.no_initial {
                        continue;
                    }
                    if st.spec.take.is_some_and(|max| st.emitted >= max) {
                        continue;
                    }
                    st.seq += 1;
                    st.emitted += 1;
                    st.pending.push_back(S2StreamEvent {
                        seq: st.seq,
                        timestamp_ms: ts,
                        domain: domain_str.clone(),
                        event: StreamEventKind::snapshot,
                        key,
                        changed_fields: Vec::new(),
                        row,
                    });
                }
                st.prev_rows = next_map;
            } else {
                for (key, row) in pairs {
                    next_map.insert(key.clone(), row.clone());
                    if st.spec.take.is_some_and(|max| st.emitted >= max) {
                        continue;
                    }
                    match st.prev_rows.get(&key) {
                        None => {
                            st.seq += 1;
                            st.emitted += 1;
                            st.pending.push_back(S2StreamEvent {
                                seq: st.seq,
                                timestamp_ms: ts,
                                domain: domain_str.clone(),
                                event: StreamEventKind::added,
                                key,
                                changed_fields: Vec::new(),
                                row,
                            });
                        }
                        Some(old_row) if old_row != &row => {
                            let changed_fields = diff_changed_fields(old_row, &row);
                            st.seq += 1;
                            st.emitted += 1;
                            st.pending.push_back(S2StreamEvent {
                                seq: st.seq,
                                timestamp_ms: ts,
                                domain: domain_str.clone(),
                                event: StreamEventKind::changed,
                                key,
                                changed_fields,
                                row,
                            });
                        }
                        Some(_) => {}
                    }
                }

                let mut removed_keys: Vec<String> = st
                    .prev_rows
                    .keys()
                    .filter(|k| !next_map.contains_key(*k))
                    .cloned()
                    .collect();
                removed_keys.sort();

                for old_key in removed_keys {
                    if st.spec.take.is_some_and(|max| st.emitted >= max) {
                        break;
                    }
                    if let Some(old_row) = st.prev_rows.remove(&old_key) {
                        st.seq += 1;
                        st.emitted += 1;
                        st.pending.push_back(S2StreamEvent {
                            seq: st.seq,
                            timestamp_ms: ts,
                            domain: domain_str.clone(),
                            event: StreamEventKind::removed,
                            key: old_key,
                            changed_fields: Vec::new(),
                            row: old_row,
                        });
                    }
                }
                st.prev_rows = next_map;
            }

            if let Some(ev) = st.pending.pop_front() {
                return Some((Ok(ev), st));
            }
        }
    }))
}
