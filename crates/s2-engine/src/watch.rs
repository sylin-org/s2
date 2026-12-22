use crate::adapter::{PlatformAdapter, S2Error};
use crate::codec::S2OutputFormat;
use crate::display::{DisplayCaptureSubscription, DisplayStreamPacket};
use crate::dsp::AnalyzedTapSubscription;
pub use crate::linq_parser::parse_namespace_watch_query_str;
use crate::linq_parser::{S2Command, namespace_collection_schema};
use crate::pipeline::{PipelineSpec, stream_file_image_raw, stream_file_media_raw};
use crate::{S2Engine, S2Response};
use futures_core::Stream;
use futures_util::{StreamExt, stream};
use linqr::entity::Queryable;
use linqr_stream::Feed;
use linqr_wire::{WireError, WireExecError, WireLimits, WireQuery};
use s2_spec::{
    AudioDirection, AudioSpectrumFrame, BindingState, CanonicalDomain, ConsoleDiffEvent,
    ConsoleScreen, DeviceClass, DisplayCaptureOptions, DisplayPreviewFrame, NamespaceDescriptor,
    NamespacePath, NamespaceValue, S2StreamEvent, ServiceStartMode, ServiceStatus, SocketProto,
    SocketState, SpectrumOptions, StreamEventKind, SystemEventRecord, TrustRing,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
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

pub fn default_system_events_interval() -> Duration {
    Duration::from_secs(1)
}

pub fn default_console_watch_interval() -> Duration {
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

/// Target monitor and capture options for `watch screen.capture` / `watch display.capture` / `watch display.preview` streams.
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
            (Some(id), false) => format!("system.display.capture/{id}"),
            (Some(id), true) => format!("system.display.preview/{id}"),
            (None, false) => "system.display.capture".into(),
            (None, true) => "system.display.preview".into(),
        }
    }
}

/// Target virtual console for `watch console` / `watch console/tty1` incremental diff streams.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleWatchTarget {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vt_key: Option<String>,
}

impl ConsoleWatchTarget {
    /// Returns the canonical policy namespace evaluated for this console watch target.
    pub fn policy_namespace(&self) -> String {
        match &self.vt_key {
            Some(id) => format!("system.console/{id}"),
            None => "system.console".into(),
        }
    }
}

/// Target Tier-0 capability namespace for reactive OS-pushed state/topology watch streams
/// (`system.audio.devices`, `system.display.monitors`, `system.appearance`, `system.clipboard`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceWatchTarget {
    pub canonical: String,
}

impl NamespaceWatchTarget {
    /// Returns the canonical policy namespace evaluated for this watch target.
    pub fn policy_namespace(&self) -> &str {
        &self.canonical
    }

    /// Returns the canonical OS event-bus namespace key passed to
    /// [`crate::adapter::PlatformAdapter::wait_namespace_event`].
    pub fn event_bus_namespace(&self) -> &str {
        match self.canonical.as_str() {
            "system.audio.devices"
            | "system.audio.devices.playback"
            | "system.audio.devices.recording" => "system.audio.devices",
            "system.display.monitors" => "system.display.monitors",
            "system.appearance" => "system.appearance",
            "system.clipboard" | "system.clipboard.mime" => "system.clipboard",
            other => other,
        }
    }

    /// Returns the canonical namespace path used to fetch snapshot rows via `NamespaceGet`.
    pub fn fetch_canonical(&self) -> &str {
        match self.canonical.as_str() {
            "system.clipboard" => "system.clipboard.mime",
            other => other,
        }
    }

    /// Returns the registered `s2_codec()` entity name if this namespace exposes a typed schema.
    pub fn codec_entity(&self) -> Option<&'static str> {
        match self.canonical.as_str() {
            "system.events" => Some("system.events"),
            "system.audio.devices" => Some("system.audio.devices"),
            "system.audio.devices.playback" => Some("system.audio.devices.playback"),
            "system.audio.devices.recording" => Some("system.audio.devices.recording"),
            "system.display.monitors" => Some("system.display.monitors"),
            "system.console.vts" => Some("system.console.vts"),
            "system.clipboard" | "system.clipboard.mime" => Some("system.clipboard.mime"),
            _ => None,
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
    pub namespace: Option<NamespaceWatchTarget>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub console: Option<ConsoleWatchTarget>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pipeline: Option<PipelineSpec>,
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
            namespace: None,
            console: None,
            pipeline: None,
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
            namespace: None,
            console: None,
            pipeline: None,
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
            namespace: None,
            console: None,
            pipeline: None,
            output_format: None,
        }
    }

    pub fn for_namespace(target: NamespaceWatchTarget) -> Self {
        let interval = if target.canonical == "system.events" {
            default_system_events_interval()
        } else {
            default_watch_interval()
        };
        Self {
            domain: CanonicalDomain::Capabilities,
            point_key: None,
            wire_query: WireQuery::default(),
            take: None,
            within: None,
            interval,
            no_initial: false,
            spectrum: None,
            display: None,
            namespace: Some(target),
            console: None,
            pipeline: None,
            output_format: None,
        }
    }

    pub fn for_console(target: ConsoleWatchTarget) -> Self {
        Self {
            domain: CanonicalDomain::Capabilities,
            point_key: None,
            wire_query: WireQuery::default(),
            take: None,
            within: None,
            interval: default_console_watch_interval(),
            no_initial: false,
            spectrum: None,
            display: None,
            namespace: None,
            console: Some(target),
            pipeline: None,
            output_format: None,
        }
    }

    pub fn for_pipeline(pipeline: PipelineSpec) -> Self {
        let output_format = Some(pipeline.output);
        let take = pipeline.take;
        let within = pipeline.within;
        Self {
            domain: CanonicalDomain::Capabilities,
            point_key: None,
            wire_query: WireQuery::default(),
            take,
            within,
            interval: default_display_watch_interval(),
            no_initial: false,
            spectrum: None,
            display: None,
            namespace: None,
            console: None,
            pipeline: Some(pipeline),
            output_format,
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
    match row
        .get("id")
        .or_else(|| row.get("namespace"))
        .or_else(|| row.get("mime"))
    {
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
        order_by: query.order_by.clone(),
        select: query.select.clone(),
        skip: query.skip,
        ..WireQuery::default()
    };

    let key_col = if T::schema().columns.iter().any(|c| c.path == ["id"]) {
        "id"
    } else if T::schema().columns.iter().any(|c| c.path == ["mime"]) {
        "mime"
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

    let values = if !effective.order_by.is_empty() || effective.skip.is_some() {
        effective
            .execute_sync(rows.as_slice(), None, WATCH_LIMITS)
            .map_err(|e| map_wire_exec_err(domain, e))?
    } else {
        effective
            .execute_async(Feed::replay(rows), None, WATCH_LIMITS)
            .await
            .map_err(|e| map_wire_exec_err(domain, e))?
    };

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
            let eng = Arc::clone(engine);
            let rows: Vec<s2_spec::NamespaceCapabilityRow> = tokio::task::spawn_blocking(move || {
                eng.reconciled_capabilities(TrustRing::Local, false)
                    .iter()
                    .map(NamespaceDescriptor::to_capability_row)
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
        .map_err(|e| map_wire_exec_err("system.display.capture", e))?;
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
    if let Some(ref pipeline) = spec.pipeline {
        if let Some((path, width, mode)) = pipeline.single_file_image() {
            let prefer_jpeg = pipeline.output.prefers_jpeg();
            return stream_file_image_raw(
                Arc::clone(engine.adapter()),
                path.to_owned(),
                width,
                mode,
                prefer_jpeg,
                spec.take.or(pipeline.take),
                spec.within.or(pipeline.within),
            );
        }
        if let Some((path, width, mode, loop_media)) = pipeline.single_file_media_visual() {
            let prefer_jpeg = pipeline.output.prefers_jpeg();
            return stream_file_media_raw(
                Arc::clone(engine.adapter()),
                path.to_owned(),
                width,
                mode,
                loop_media,
                prefer_jpeg,
                spec.take.or(pipeline.take),
                spec.within.or(pipeline.within),
            );
        }
    }

    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let target = match spec.display.clone() {
        Some(t) => t,
        None => {
            return Box::pin(stream::once(async {
                Err(S2Error::Parse {
                    message: "missing display target in watch specification".into(),
                    hint: "Try `s2 watch screen.capture width=256 mode=rgb every 500ms`.".into(),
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
/// dominant color, encoder metadata, and lazy base64 payloads (`system.display.capture` / `preview`).
pub fn stream_display_capture(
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
                        domain: "system.display.capture".to_owned(),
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

fn fetch_namespace_watch_tick(
    engine: &S2Engine,
    target: &NamespaceWatchTarget,
    wire_query: &WireQuery,
) -> Result<Vec<(String, Value)>, S2Error> {
    let fetch_canonical = target.fetch_canonical();
    let path = NamespacePath::parse(fetch_canonical).map_err(|message| S2Error::Parse {
        message,
        hint: "Use a canonical watchable namespace such as `system.audio.devices`, `system.display.monitors`, `system.appearance`, or `system.clipboard`.".into(),
    })?;

    if let Some(schema) = namespace_collection_schema(fetch_canonical) {
        let mut effective = WireQuery {
            filter: wire_query.filter.clone(),
            select: wire_query.select.clone(),
            ..WireQuery::default()
        };
        let key_col = if schema.columns.iter().any(|c| c.path == ["id"]) {
            "id"
        } else if schema.columns.iter().any(|c| c.path == ["mime"]) {
            "mime"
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

        let resp = engine.execute_command(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: Some(effective),
            details: false,
            capture_opts: None,
            output_format: None,
        })?;

        match resp {
            S2Response::QueryResult { rows, .. } => {
                let mut keyed = Vec::with_capacity(rows.len());
                for mut val in rows {
                    let key = extract_row_key(&val);
                    if injected_key
                        && let Some(obj) = val.as_object_mut()
                    {
                        obj.remove(key_col);
                    }
                    keyed.push((key, val));
                }
                return Ok(keyed);
            }
            other => {
                return Err(S2Error::Adapter(format!(
                    "unexpected response while watching `{}`: {other:?}",
                    target.canonical
                )));
            }
        }
    }

    // Subtree / scalar namespace (e.g. `system.appearance`): emit a single keyed object row.
    let resp = engine.execute_command(S2Command::NamespaceGet {
        path,
        mime_hint: None,
        query: None,
        details: false,
        capture_opts: None,
        output_format: None,
    })?;

    match resp {
        S2Response::NamespaceRead(report) => {
            let mut val = match report.value {
                NamespaceValue::Subtree { entries } => {
                    let mut map = serde_json::Map::with_capacity(entries.len());
                    for (k, v) in entries {
                        map.insert(k, v);
                    }
                    Value::Object(map)
                }
                other => serde_json::to_value(other).map_err(|e| {
                    S2Error::Adapter(format!(
                        "failed to serialize namespace value for `{}`: {e}",
                        target.canonical
                    ))
                })?,
            };
            if let Some(ref select_fields) = wire_query.select
                && let Some(obj) = val.as_object()
            {
                let mut projected = serde_json::Map::with_capacity(select_fields.len());
                for field in select_fields {
                    if let Some(v) = obj.get(field) {
                        projected.insert(field.clone(), v.clone());
                    }
                }
                val = Value::Object(projected);
            }
            Ok(vec![(target.canonical.clone(), val)])
        }
        other => Err(S2Error::Adapter(format!(
            "unexpected response while watching `{}`: {other:?}",
            target.canonical
        ))),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MonitorSnap {
    name: String,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    refresh_hz: u32,
    scale_bits: u64,
    primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ServiceSnap {
    display_name: String,
    status: ServiceStatus,
    start_mode: ServiceStartMode,
    pid: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DeviceSnap {
    name: String,
    class: DeviceClass,
    binding: BindingState,
    problem_code: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SocketSnap {
    protocol: SocketProto,
    local_addr: String,
    port: u64,
    state: SocketState,
    process_name: String,
    pid: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AudioDeviceSnap {
    name: String,
    direction: AudioDirection,
    is_default: bool,
    connected: bool,
    volume_milli: i64,
    muted: bool,
}

#[derive(Clone, Debug, Default)]
struct SystemEventsBaseline {
    monitors: Option<BTreeMap<String, MonitorSnap>>,
    services: Option<BTreeMap<String, ServiceSnap>>,
    devices: Option<BTreeMap<String, DeviceSnap>>,
    sockets: Option<BTreeMap<String, SocketSnap>>,
    audio_devices: Option<BTreeMap<String, AudioDeviceSnap>>,
}

fn capture_system_events_baseline(
    adapter: &dyn PlatformAdapter,
    include_audio: bool,
) -> SystemEventsBaseline {
    let monitors = adapter.namespace_display_monitors().ok().map(|rows| {
        rows.into_iter()
            .map(|m| {
                (
                    m.id,
                    MonitorSnap {
                        name: m.name,
                        width: m.width,
                        height: m.height,
                        x: m.x,
                        y: m.y,
                        refresh_hz: m.refresh_hz,
                        scale_bits: m.scale.to_bits(),
                        primary: m.primary,
                    },
                )
            })
            .collect()
    });

    let services = adapter.services(None).ok().map(|rows| {
        rows.into_iter()
            .map(|s| {
                (
                    s.id,
                    ServiceSnap {
                        display_name: s.display_name,
                        status: s.status,
                        start_mode: s.start_mode,
                        pid: s.pid,
                    },
                )
            })
            .collect()
    });

    let devices = adapter.devices().ok().map(|(rows, _)| {
        rows.into_iter()
            .map(|d| {
                (
                    d.id,
                    DeviceSnap {
                        name: d.name,
                        class: d.class,
                        binding: d.binding,
                        problem_code: d.problem_code,
                    },
                )
            })
            .collect()
    });

    let sockets = adapter.sockets().ok().map(|rows| {
        rows.into_iter()
            .map(|s| {
                (
                    s.id,
                    SocketSnap {
                        protocol: s.protocol,
                        local_addr: s.local_addr,
                        port: s.port,
                        state: s.state,
                        process_name: s.process_name,
                        pid: s.pid,
                    },
                )
            })
            .collect()
    });

    let audio_devices = if include_audio {
        adapter.namespace_audio_devices().ok().map(|rows| {
            rows.into_iter()
                .map(|a| {
                    (
                        a.id,
                        AudioDeviceSnap {
                            name: a.name,
                            direction: a.direction,
                            is_default: a.is_default,
                            connected: a.connected,
                            volume_milli: (a.volume * 1000.0).round() as i64,
                            muted: a.muted,
                        },
                    )
                })
                .collect()
        })
    } else {
        None
    };

    SystemEventsBaseline {
        monitors,
        services,
        devices,
        sockets,
        audio_devices,
    }
}

impl SystemEventsBaseline {
    fn diff_and_update(
        &mut self,
        next: SystemEventsBaseline,
        ts_ms: u64,
        id_counter: &mut u64,
    ) -> Vec<SystemEventRecord> {
        let mut events = Vec::new();
        let mut make_id = || {
            *id_counter += 1;
            format!("ev-{ts_ms}-{}", *id_counter)
        };

        // 1. display.monitors -> category: "display.monitor"
        if let Some(curr) = next.monitors {
            if let Some(prev) = &self.monitors {
                for (id, m) in &curr {
                    match prev.get(id) {
                        None => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "display.monitor".into(),
                            event: "connect".into(),
                            target: id.clone(),
                            detail: format!("{} ({}x{}@{}Hz)", m.name, m.width, m.height, m.refresh_hz),
                            source: "reconcile/display.monitors".into(),
                        }),
                        Some(old) if old != m => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "display.monitor".into(),
                            event: "changed".into(),
                            target: id.clone(),
                            detail: format!(
                                "{} ({}x{}@{}Hz, primary={})",
                                m.name, m.width, m.height, m.refresh_hz, m.primary
                            ),
                            source: "reconcile/display.monitors".into(),
                        }),
                        Some(_) => {}
                    }
                }
                for (id, old) in prev {
                    if !curr.contains_key(id) {
                        events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "display.monitor".into(),
                            event: "disconnect".into(),
                            target: id.clone(),
                            detail: format!("{} disconnected", old.name),
                            source: "reconcile/display.monitors".into(),
                        });
                    }
                }
            }
            self.monitors = Some(curr);
        }

        // 2. services -> category: "service"
        if let Some(curr) = next.services {
            if let Some(prev) = &self.services {
                for (id, s) in &curr {
                    match prev.get(id) {
                        None => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "service".into(),
                            event: "added".into(),
                            target: id.clone(),
                            detail: format!("{} ({:?})", s.display_name, s.status),
                            source: "reconcile/services".into(),
                        }),
                        Some(old) if old != s => {
                            let (ev_name, detail) = if old.status != ServiceStatus::up
                                && s.status == ServiceStatus::up
                            {
                                (
                                    "started",
                                    format!(
                                        "{} started ({:?} -> {:?})",
                                        s.display_name, old.status, s.status
                                    ),
                                )
                            } else if old.status == ServiceStatus::up
                                && s.status != ServiceStatus::up
                            {
                                (
                                    "stopped",
                                    format!(
                                        "{} stopped ({:?} -> {:?})",
                                        s.display_name, old.status, s.status
                                    ),
                                )
                            } else {
                                (
                                    "changed",
                                    format!(
                                        "{} changed (status={:?}, start_mode={:?}, pid={:?})",
                                        s.display_name, s.status, s.start_mode, s.pid
                                    ),
                                )
                            };
                            events.push(SystemEventRecord {
                                id: make_id(),
                                ts_ms,
                                category: "service".into(),
                                event: ev_name.into(),
                                target: id.clone(),
                                detail,
                                source: "reconcile/services".into(),
                            });
                        }
                        Some(_) => {}
                    }
                }
                for (id, old) in prev {
                    if !curr.contains_key(id) {
                        events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "service".into(),
                            event: "removed".into(),
                            target: id.clone(),
                            detail: format!("{} removed", old.display_name),
                            source: "reconcile/services".into(),
                        });
                    }
                }
            }
            self.services = Some(curr);
        }

        // 3. devices -> category: "device"
        if let Some(curr) = next.devices {
            if let Some(prev) = &self.devices {
                for (id, d) in &curr {
                    match prev.get(id) {
                        None => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "device".into(),
                            event: "connect".into(),
                            target: id.clone(),
                            detail: format!("{} ({:?})", d.name, d.class),
                            source: "reconcile/devices".into(),
                        }),
                        Some(old) if old != d => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "device".into(),
                            event: "changed".into(),
                            target: id.clone(),
                            detail: format!(
                                "{} (binding={:?}, problem_code={})",
                                d.name, d.binding, d.problem_code
                            ),
                            source: "reconcile/devices".into(),
                        }),
                        Some(_) => {}
                    }
                }
                for (id, old) in prev {
                    if !curr.contains_key(id) {
                        events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "device".into(),
                            event: "disconnect".into(),
                            target: id.clone(),
                            detail: format!("{} disconnected", old.name),
                            source: "reconcile/devices".into(),
                        });
                    }
                }
            }
            self.devices = Some(curr);
        }

        // 4. sockets -> category: "socket"
        if let Some(curr) = next.sockets {
            if let Some(prev) = &self.sockets {
                for (id, s) in &curr {
                    match prev.get(id) {
                        None => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "socket".into(),
                            event: "added".into(),
                            target: id.clone(),
                            detail: format!(
                                "{:?} {}:{} ({})",
                                s.protocol, s.local_addr, s.port, s.process_name
                            ),
                            source: "reconcile/sockets".into(),
                        }),
                        Some(old) if old != s => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "socket".into(),
                            event: "changed".into(),
                            target: id.clone(),
                            detail: format!(
                                "{:?} {}:{} ({}, state={:?})",
                                s.protocol, s.local_addr, s.port, s.process_name, s.state
                            ),
                            source: "reconcile/sockets".into(),
                        }),
                        Some(_) => {}
                    }
                }
                for (id, old) in prev {
                    if !curr.contains_key(id) {
                        events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "socket".into(),
                            event: "removed".into(),
                            target: id.clone(),
                            detail: format!(
                                "{:?} {}:{} ({}) closed",
                                old.protocol, old.local_addr, old.port, old.process_name
                            ),
                            source: "reconcile/sockets".into(),
                        });
                    }
                }
            }
            self.sockets = Some(curr);
        }

        // 5. audio.devices (fallback diff when OS push is absent) -> category: "audio.device"
        if let Some(curr) = next.audio_devices {
            if let Some(prev) = &self.audio_devices {
                for (id, a) in &curr {
                    match prev.get(id) {
                        None => events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "audio.device".into(),
                            event: if a.connected { "connect" } else { "changed" }.into(),
                            target: id.clone(),
                            detail: format!("{} ({:?})", a.name, a.direction),
                            source: "reconcile/audio.devices".into(),
                        }),
                        Some(old) if old != a => {
                            let (ev_name, detail) = if !old.connected && a.connected {
                                ("connect", format!("{} ({:?}) connected", a.name, a.direction))
                            } else if old.connected && !a.connected {
                                (
                                    "disconnect",
                                    format!("{} ({:?}) disconnected", a.name, a.direction),
                                )
                            } else if !old.is_default && a.is_default {
                                (
                                    "default_changed",
                                    format!("{} set as default {:?}", a.name, a.direction),
                                )
                            } else {
                                (
                                    "changed",
                                    format!(
                                        "{} (volume={:.2}, muted={})",
                                        a.name,
                                        (a.volume_milli as f64) / 1000.0,
                                        a.muted
                                    ),
                                )
                            };
                            events.push(SystemEventRecord {
                                id: make_id(),
                                ts_ms,
                                category: "audio.device".into(),
                                event: ev_name.into(),
                                target: id.clone(),
                                detail,
                                source: "reconcile/audio.devices".into(),
                            });
                        }
                        Some(_) => {}
                    }
                }
                for (id, old) in prev {
                    if !curr.contains_key(id) {
                        events.push(SystemEventRecord {
                            id: make_id(),
                            ts_ms,
                            category: "audio.device".into(),
                            event: "disconnect".into(),
                            target: id.clone(),
                            detail: format!("{} disconnected", old.name),
                            source: "reconcile/audio.devices".into(),
                        });
                    }
                }
            }
            self.audio_devices = Some(curr);
        }

        events
    }
}

struct SystemEventsState {
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    os_rx: Option<broadcast::Receiver<SystemEventRecord>>,
    diff_audio: bool,
    baseline: SystemEventsBaseline,
    reconcile_timer: Option<tokio::time::Interval>,
    reconcile_cadence: Duration,
    seq: u64,
    id_counter: u64,
    emitted: usize,
    initialized: bool,
    pending: VecDeque<S2StreamEvent>,
    deadline: Option<tokio::time::Instant>,
    done: bool,
}

async fn enqueue_system_event(
    st: &mut SystemEventsState,
    mut rec: SystemEventRecord,
    stream_kind: StreamEventKind,
) -> Result<(), S2Error> {
    if st.spec.take.is_some_and(|max| st.emitted >= max) {
        return Ok(());
    }
    if rec.ts_ms == 0 {
        rec.ts_ms = now_epoch_ms();
    }
    if rec.id.is_empty() {
        st.id_counter += 1;
        rec.id = format!("ev-{}-{}", rec.ts_ms, st.id_counter);
    }
    let ts_ms = rec.ts_ms;
    let pairs = eval_feed_snapshot(vec![rec], &st.spec.wire_query, "system.events").await?;
    for (key, row) in pairs {
        if st.spec.take.is_some_and(|max| st.emitted >= max) {
            break;
        }
        st.seq += 1;
        st.emitted += 1;
        st.pending.push_back(S2StreamEvent {
            seq: st.seq,
            timestamp_ms: ts_ms,
            domain: "system.events".to_owned(),
            event: stream_kind,
            key,
            changed_fields: Vec::new(),
            row,
        });
    }
    Ok(())
}

/// Starts the unified multiplexed `system.events` (`events`) OS event stream.
///
/// Subscribes immediately to native OS-pushed events via
/// [`PlatformAdapter::subscribe_system_events`] (zero-polling latency) while concurrently
/// running a lightweight reconciliation timer (`spec.interval`, default `1s`, floored to `250ms`)
/// that silently seeds baseline topology on tick 0 and emits only real live transitions across
/// `display.monitors`, `services`, `devices`, `sockets`, and (when OS push is unavailable)
/// `audio.devices`. Every [`SystemEventRecord`] is evaluated through LinqR [`WireQuery`] via
/// [`Feed::replay`].
pub fn stream_system_events(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let os_rx = engine.adapter().subscribe_system_events();
    let diff_audio = os_rx.is_none();
    let reconcile_cadence = spec.interval.max(Duration::from_millis(250));
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);

    let init = SystemEventsState {
        engine,
        spec,
        os_rx,
        diff_audio,
        baseline: SystemEventsBaseline::default(),
        reconcile_timer: None,
        reconcile_cadence,
        seq: 0,
        id_counter: 0,
        emitted: 0,
        initialized: false,
        pending: VecDeque::new(),
        deadline,
        done: false,
    };

    enum NextWake {
        OsEvent(Result<SystemEventRecord, broadcast::error::RecvError>),
        Reconcile,
        Timeout,
    }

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

            if !st.initialized {
                st.initialized = true;

                // Silently seed diff baseline on tick 0 (never emit initial snapshot flood).
                let adapter = Arc::clone(st.engine.adapter());
                let include_audio = st.diff_audio;
                if let Ok(base) = tokio::task::spawn_blocking(move || {
                    capture_system_events_baseline(adapter.as_ref(), include_audio)
                })
                .await
                {
                    st.baseline = base;
                }

                let mut timer = tokio::time::interval_at(
                    tokio::time::Instant::now() + st.reconcile_cadence,
                    st.reconcile_cadence,
                );
                timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                st.reconcile_timer = Some(timer);

                if !st.spec.no_initial {
                    let ts = now_epoch_ms();
                    st.id_counter += 1;
                    let ready = SystemEventRecord {
                        id: format!("ev-{ts}-{}", st.id_counter),
                        ts_ms: ts,
                        category: "system".into(),
                        event: "ready".into(),
                        target: "system.events".into(),
                        detail: "Monitoring OS events (audio.device, display.monitor, appearance, service, device, socket)".into(),
                        source: st.engine.adapter().info().adapter_id,
                    };
                    if let Err(e) = enqueue_system_event(&mut st, ready, StreamEventKind::snapshot).await
                    {
                        st.done = true;
                        return Some((Err(e), st));
                    }
                    if let Some(ev) = st.pending.pop_front() {
                        return Some((Ok(ev), st));
                    }
                }
                continue;
            }

            let wake = tokio::select! {
                biased;
                res = async {
                    match st.os_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => NextWake::OsEvent(res),
                _ = async {
                    match st.deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending().await,
                    }
                } => NextWake::Timeout,
                _ = async {
                    match st.reconcile_timer.as_mut() {
                        Some(timer) => {
                            timer.tick().await;
                        }
                        None => std::future::pending().await,
                    }
                } => NextWake::Reconcile,
            };

            match wake {
                NextWake::Timeout => return None,
                NextWake::OsEvent(Ok(rec)) => {
                    if let Err(e) = enqueue_system_event(&mut st, rec, StreamEventKind::added).await {
                        st.done = true;
                        return Some((Err(e), st));
                    }
                }
                NextWake::OsEvent(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                NextWake::OsEvent(Err(broadcast::error::RecvError::Closed)) => {
                    st.os_rx = None;
                    continue;
                }
                NextWake::Reconcile => {
                    let adapter = Arc::clone(st.engine.adapter());
                    let include_audio = st.diff_audio;
                    let next_snap = match tokio::task::spawn_blocking(move || {
                        capture_system_events_baseline(adapter.as_ref(), include_audio)
                    })
                    .await
                    {
                        Ok(s) => s,
                        Err(e) => {
                            st.done = true;
                            return Some((
                                Err(S2Error::Adapter(format!(
                                    "system.events reconcile task join error: {e}"
                                ))),
                                st,
                            ));
                        }
                    };
                    let ts = now_epoch_ms();
                    let diffs = st
                        .baseline
                        .diff_and_update(next_snap, ts, &mut st.id_counter);
                    for rec in diffs {
                        if st.spec.take.is_some_and(|max| st.emitted >= max) {
                            break;
                        }
                        if let Err(e) =
                            enqueue_system_event(&mut st, rec, StreamEventKind::added).await
                        {
                            st.done = true;
                            return Some((Err(e), st));
                        }
                    }
                }
            }

            if let Some(ev) = st.pending.pop_front() {
                return Some((Ok(ev), st));
            }
        }
    }))
}

/// Starts a reactive OS-pushed event stream over a watchable Tier-0 capability namespace
/// (`system.events`, `system.audio.devices`, `system.display.monitors`, `system.appearance`, `system.clipboard`).
///
/// Uses [`crate::adapter::PlatformAdapter::wait_namespace_event`] between ticks so OS-pushed
/// notifications wake the diff loop immediately without busy-polling, and dispatches
/// `system.events` to the multiplexed [`stream_system_events`] stream.
pub fn stream_namespace_events(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let Some(target) = spec.namespace.clone() else {
        return Box::pin(stream::once(async {
            Err(S2Error::Parse {
                message: "missing namespace target in watch specification".into(),
                hint: "Try `s2 watch events`, `s2 watch audio.devices`, `s2 watch display.monitors`, `s2 watch appearance`, or `s2 watch clipboard`.".into(),
            })
        }));
    };

    if target.canonical == "system.events" {
        return stream_system_events(engine, spec);
    }

    let init = (
        WatchState {
            engine,
            spec,
            seq: 0,
            emitted: 0,
            initialized: false,
            prev_rows: HashMap::new(),
            pending: VecDeque::new(),
            deadline,
            done: false,
        },
        target,
    );

    Box::pin(stream::unfold(init, |(mut st, target)| async move {
        if st.done {
            return None;
        }
        if let Some(ev) = st.pending.pop_front() {
            return Some((Ok(ev), (st, target)));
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

                let adapter = Arc::clone(st.engine.adapter());
                let bus_ns = target.event_bus_namespace().to_owned();
                let _ = tokio::task::spawn_blocking(move || {
                    adapter.wait_namespace_event(&bus_ns, wait_dur)
                })
                .await;

                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }
            }

            let engine_ref = Arc::clone(&st.engine);
            let target_ref = target.clone();
            let query_ref = st.spec.wire_query.clone();
            let tick_res = tokio::task::spawn_blocking(move || {
                fetch_namespace_watch_tick(&engine_ref, &target_ref, &query_ref)
            })
            .await;

            let pairs = match tick_res {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => {
                    st.done = true;
                    return Some((Err(e), (st, target)));
                }
                Err(e) => {
                    st.done = true;
                    return Some((
                        Err(S2Error::Adapter(format!("namespace watch task join error: {e}"))),
                        (st, target),
                    ));
                }
            };

            let ts = now_epoch_ms();
            let domain_str = target.canonical.clone();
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
                return Some((Ok(ev), (st, target)));
            }
        }
    }))
}

struct ConsoleWatchState {
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    vt_key: Option<String>,
    interval: Duration,
    prev: Option<ConsoleScreen>,
    seq: u64,
    emitted: usize,
    deadline: Option<tokio::time::Instant>,
    done: bool,
}

/// Starts a demand-activated incremental virtual console diff stream (`system.console`).
///
/// Zero background threads and 0% idle load when dropped. Polls
/// [`PlatformAdapter::namespace_console_screen`] at `spec.interval` (default `500ms`,
/// clamped to a `100ms` floor), emits an initial `full: true` [`ConsoleDiffEvent`] (unless
/// `spec.no_initial` is set), and subsequently emits **only** when [`ConsoleScreen::diff_from`]
/// detects changed rows, dimensions, active state, or cursor movement.
pub fn watch_console_stream(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<ConsoleDiffEvent, S2Error>> + Send>> {
    let Some(target) = spec.console.clone() else {
        return Box::pin(stream::once(async {
            Err(S2Error::Parse {
                message: "missing console target in watch specification".into(),
                hint: "Try `s2 watch console` or `s2 watch console/tty1`.".into(),
            })
        }));
    };

    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let interval = spec.interval.max(Duration::from_millis(100));

    let init = ConsoleWatchState {
        engine,
        spec,
        vt_key: target.vt_key,
        interval,
        prev: None,
        seq: 0,
        emitted: 0,
        deadline,
        done: false,
    };

    Box::pin(stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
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

            if st.prev.is_some() {
                let mut wait_dur = st.interval;
                if let Some(dl) = st.deadline {
                    let now = tokio::time::Instant::now();
                    if now >= dl {
                        return None;
                    }
                    wait_dur = wait_dur.min(dl.saturating_duration_since(now));
                }
                tokio::time::sleep(wait_dur).await;
                if let Some(dl) = st.deadline
                    && tokio::time::Instant::now() >= dl
                {
                    return None;
                }
            }

            let adapter = Arc::clone(st.engine.adapter());
            let vt_key = st.vt_key.clone();
            let read_res = tokio::task::spawn_blocking(move || {
                adapter.namespace_console_screen(vt_key.as_deref())
            })
            .await;

            let screen = match read_res {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
                Err(e) => {
                    st.done = true;
                    return Some((
                        Err(S2Error::Adapter(format!("console watch task join error: {e}"))),
                        st,
                    ));
                }
            };

            let ts = now_epoch_ms();
            let is_initial = st.prev.is_none();
            let next_seq = st.seq + 1;
            let diff = screen.diff_from(st.prev.as_ref(), next_seq, ts);
            st.prev = Some(screen);

            if is_initial && st.spec.no_initial {
                continue;
            }

            if let Some(ev) = diff {
                st.seq = next_seq;
                st.emitted += 1;
                return Some((Ok(ev), st));
            }
        }
    }))
}

/// Starts a reactive stream over `spec.domain`, filtering each snapshot through `linqr_stream::Feed`
/// and diffing keyed rows across ticks to emit `snapshot`, `added`, `changed`, and `removed` events.
pub fn stream_watch(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    if let Some(ref pipeline) = spec.pipeline {
        if pipeline.single_file_image().is_some() || pipeline.single_file_media_visual().is_some() {
            return stream_display_capture(engine, spec);
        }
        let mime = pipeline.output.as_mime();
        return Box::pin(stream::once(async move {
            Err(S2Error::Parse {
                message: format!(
                    "media pipeline targeting `{mime}` emits binary media frames and cannot be streamed as JSON `S2StreamEvent`s"
                ),
                hint: "Use `S2Engine::subscribe_media_pipeline(spec)` (or the binary media streaming endpoint).".into(),
            })
        }));
    }
    if spec.console.is_some() {
        let diff_stream = watch_console_stream(engine, spec);
        return Box::pin(diff_stream.map(|res| {
            res.map(|diff| {
                let kind = if diff.full {
                    StreamEventKind::snapshot
                } else {
                    StreamEventKind::changed
                };
                let key = diff.id.clone();
                let seq = diff.seq;
                let timestamp_ms = diff.timestamp_ms;
                let row = serde_json::to_value(&diff).unwrap_or(Value::Null);
                S2StreamEvent {
                    seq,
                    timestamp_ms,
                    domain: "system.console".to_owned(),
                    event: kind,
                    key,
                    changed_fields: Vec::new(),
                    row,
                }
            })
        }));
    }
    if spec.spectrum.is_some() {
        return stream_audio_spectrum(engine, spec);
    }
    if spec.display.is_some() {
        return stream_display_capture(engine, spec);
    }
    if spec.namespace.is_some() {
        return stream_namespace_events(engine, spec);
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
