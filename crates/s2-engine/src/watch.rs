#[cfg(feature = "media")]
use linqr_wire::AuthorizedRule;
#[cfg(feature = "media")]
use s2_spec::AudioSpectrumFrame;
use crate::permits::permit_for_ring;
use crate::adapter::{PlatformAdapter, S2Error};
use crate::codec::S2OutputFormat;
#[cfg(feature = "media")]
use crate::display::{DisplayCaptureSubscription, DisplayStreamPacket};
#[cfg(feature = "media")]
use crate::dsp::AnalyzedTapSubscription;
pub use crate::linq_parser::parse_namespace_watch_query_str;
use crate::linq_parser::S2Command;
use crate::pipeline_model::PipelineSpec;
#[cfg(feature = "media")]
use crate::pipeline::{ stream_file_image_raw, stream_file_media_raw};
use crate::{S2Engine, S2Response};
use futures_core::Stream;
use futures_util::{StreamExt, stream};
use linqr::entity::Queryable;
use linqr::prelude::{LinqSource,Permit};
use linqr::ir::Delta;
use linqr_stream::{KeyedChange, KeyedView, CompleteSnapshot};
use linqr_wire::{Questions, AllOrError, KeyedSelection};
use linqr_wire::{WireLimits, WireQuery, WireResponse};
use s2_spec::{
    CapabilityPolicy, AudioDirection, BindingState, CanonicalDomain, ConsoleDiffEvent,
    ConsoleScreen, DeviceClass, DisplayCaptureOptions,
    NamespacePath, NamespaceValue, S2StreamEvent, ServiceStartMode, ServiceStatus, SocketProto,
    SocketState, SpectrumOptions, StreamEventKind, SystemEventRecord, TrustRing,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const MAX_WATCH_ROWS: usize = 5_000;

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
            "system.capability.transitions" => Some("system.capability.transitions"),
            "system.conditions" => Some("system.conditions"),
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

/// A count of matching changes, or a continuously matching metric.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Temporal {
    Rate { duration: Duration, at_least: usize },
    Sustained(Duration),
}

/// Declarative reactive stream specification parsed from `s2 [this] watch <domain> ...`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WatchSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporal: Option<Temporal>,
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
            temporal: None,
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
            temporal: None,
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
            temporal: None,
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
        } else if target.canonical == crate::transitions::DOMAIN {
            crate::transitions::DEFAULT_INTERVAL
        } else {
            default_watch_interval()
        };
        Self {
            temporal: None,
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
            temporal: None,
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
            temporal: None,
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

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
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

fn query_error(domain:&str, error:impl std::fmt::Display)->S2Error{
    S2Error::Query{domain:domain.into(),message:error.to_string(),hint:format!("Check fields with s2 describe {domain}. Watches require a complete selection.")}
}

type Rows = Vec<(String,Value)>;

// The event envelope always carries the authorized key, even for a narrow row projection.
fn keyed_request(schema:&'static linqr::entity::Schema,query:&WireQuery)->Result<(WireQuery,&'static str,bool),S2Error>{
    let [id] = schema.key else {return Err(query_error(schema.entity,"A single declared row key is required"))};
    let [key]=schema.col(*id).path.as_slice() else {return Err(query_error(schema.entity,"Expected a flat row key"))};
    let mut request=query.clone();
    let mut hidden=false;
    if let Some(fields)=request.select.as_mut() && !fields.iter().any(|f|f==key){
        fields.push((*key).into());
        hidden=true;
    }
    Ok((request,key,hidden))
}

fn split_row(mut value:Value,key:&str,hidden:bool)->Result<(String,Value),S2Error>{
    let id=match value.get(key){
        Some(Value::String(s))=>s.clone(),
        Some(Value::Number(n))=>n.to_string(),
        _=>return Err(query_error(key,"Missing or invalid row identity")),
    };
    if hidden && let Some(row)=value.as_object_mut(){row.remove(key);}
    Ok((id,value))
}

type OrderedRows<T> = Box<dyn Fn(&[T]) -> Result<Rows, S2Error> + Send + Sync>;

pub(super) struct Selection<T: Queryable> {
    ordered: Option<OrderedRows<T>>,
    plan: KeyedSelection<T>,
    key: &'static str,
    hidden: bool,
}

impl<T: Queryable> Selection<T> {
    pub(super) fn new(query: &WireQuery) -> Result<Self, S2Error> {
        Self::with_permit(
            query,
            permit_for_ring(
                CanonicalDomain::Capabilities,
                TrustRing::Local,
                &CapabilityPolicy::default(),
            ),
        )
    }
    fn with_permit(query: &WireQuery, permit: Permit<'static, T>) -> Result<Self, S2Error> {
        let (mut request, key, hidden) = keyed_request(T::schema(), query)?;
        let order = std::mem::take(&mut request.order_by);
        let plan = permit
            .answers(AllOrError {
                max_rows: MAX_WATCH_ROWS,
            })
            .compile(&request)
            .map_err(|e| query_error(T::NAME, e))?;
        let ordered = if order.is_empty() {
            None
        } else {
            request.order_by = order;
            // One extra row exposes overflow instead of silently accepting a partial baseline.
            let limits = WireLimits {
                default_take: MAX_WATCH_ROWS + 1,
                max_take: MAX_WATCH_ROWS + 1,
            };
            let plan = permit
                .answers(limits)
                .compile(&request)
                .map_err(|e| query_error(T::NAME, e))?;
            Some(Box::new(move |rows: &[T]| {
                let WireResponse::Rows(rows) =
                    rows.ask(&plan).map_err(|e| query_error(T::NAME, e))?
                else {
                    return Err(query_error(T::NAME, "Expected inventory rows"));
                };
                if rows.len() > MAX_WATCH_ROWS {
                    return Err(query_error(T::NAME, "Watch snapshot exceeds the row limit"));
                }
                rows.into_iter()
                    .map(|v| split_row(v, key, hidden))
                    .collect()
            }) as OrderedRows<T>)
        };
        Ok(Self {
            plan,
            key,
            hidden,
            ordered,
        })
    }
    fn snapshot(&self, rows: &[T]) -> Result<Rows, S2Error> {
        if let Some(order) = &self.ordered {
            return order(rows);
        }
        rows.ask(&self.plan)
            .map_err(|e| query_error(T::NAME, e))?
            .into_iter()
            .map(|(_, v)| split_row(v, self.key, self.hidden))
            .collect()
    }
    pub(super) fn event(&self, row: &T) -> Result<Option<(String, Value)>, S2Error> {
        self.plan
            .present(row)
            .map_err(|e| query_error(T::NAME, e))?
            .map(|(_, v)| split_row(v, self.key, self.hidden))
            .transpose()
    }
}

type ReadSnapshot = Arc<dyn Fn() -> Result<Rows, S2Error> + Send + Sync>;

fn inventory_reader<T: Queryable>(
    permit: Permit<'static, T>,
    query: &WireQuery,
    read: impl Fn() -> Result<Vec<T>, S2Error> + Send + Sync + 'static,
) -> Result<ReadSnapshot, S2Error> {
    let selection = Selection::<T>::with_permit(query, permit)?;
    Ok(Arc::new(move || selection.snapshot(&read()?)))
}

fn prepare_inventory(engine:Arc<S2Engine>, spec:&WatchSpec,ring:TrustRing,read_only:bool)->Result<ReadSnapshot,S2Error>{
    let policy = engine.policy();
    let domain = if spec.namespace.is_some() {CanonicalDomain::Capabilities} else {spec.domain};
    if spec.namespace.is_none() && domain != CanonicalDomain::Capabilities {
        let target = format!("system.telemetry.{}",domain.name());
        for verb in [s2_spec::PolicyVerb::Read, s2_spec::PolicyVerb::Stream] {
            policy.check(&target,verb,ring,read_only).map_err(|d| S2Error::PolicyDenied(Box::new(d)))?;
        }
    }
    let q=&spec.wire_query;
    let point=spec.point_key.clone();
    let adapter=engine.adapter().clone();
    let matches=move |id:&str|point.as_ref().is_none_or(|k|id.eq_ignore_ascii_case(k));
    let point=spec.point_key.clone();
    macro_rules! inventory {
        ($ty:ty,$read:expr,$test:expr)=>{{
            inventory_reader::<$ty>(permit_for_ring(domain,ring,&policy),q, move || {
                let mut rows:Vec<$ty>=$read;
                rows.retain($test);
                Ok(rows)
            })
        }};
    }
    use s2_spec::*;
    if let Some(target)=spec.namespace.clone(){
        return match target.fetch_canonical(){
            "system.conditions"=>inventory!(Condition,crate::conditions::observe(adapter.as_ref()),|_|true),
            "system.clipboard.mime"=>inventory!(ClipboardMimeEntry,adapter.namespace_clipboard_mimes()?,|_|true),
            "system.display.monitors"=>inventory!(DisplayMonitorRecord,adapter.namespace_display_monitors()?,|_|true),
            "system.console.vts"=>inventory!(ConsoleVtRecord,adapter.namespace_console_vts()?,|_|true),
            "system.audio.devices"|"system.audio.devices.playback"|"system.audio.devices.recording"=>
                inventory!(AudioDeviceRecord, engine.audio_inventory(target.fetch_canonical())?,|_|true),
            _=>{
                let query=q.clone();
                Ok(Arc::new(move||fetch_namespace_watch_tick(&engine,&target,&query)))
            }
        };
    }
    match spec.domain{
        CanonicalDomain::Lan=>inventory!(MachineCard,engine.fleet().discover_cards()?,|r|matches(&r.id)),
        CanonicalDomain::Services=>inventory!(ServiceRecord,adapter.services(point.as_deref())?,|_|true),
        CanonicalDomain::Processes=>inventory!(ProcessRecord,adapter.processes()?,|r|point.as_ref().is_none_or(|k|k.parse().ok()==Some(r.id))),
        CanonicalDomain::Sockets=>inventory!(SocketBinding,adapter.sockets()?,|r|matches(&r.id)),
        CanonicalDomain::Memory=>inventory!(MemoryPool,adapter.memory_pools()?,|r|matches(&r.id)),
        CanonicalDomain::Storage=>inventory!(StorageVolume,adapter.storage_volumes()?,|r|matches(&r.id)||point.as_ref().is_some_and(|k|r.id.eq_ignore_ascii_case(k.trim_end_matches(['\\',':'])))),
        CanonicalDomain::Devices=>inventory!(DeviceRecord,adapter.devices()?.0,|r|matches(&r.id)),
        CanonicalDomain::Metrics=>inventory!(MetricSample,adapter.metrics()?,|r|matches(&r.id)),
        CanonicalDomain::Capabilities=>inventory!(NamespaceCapabilityRow,engine.reconciled_capabilities(ring,read_only).iter().map(NamespaceDescriptor::to_capability_row).collect(),|r|matches(&r.namespace)),
        _=>Err(query_error(spec.domain.name(),"Domain is not watchable")),
    }
}

#[cfg(feature = "media")]
fn project_spectrum_frame(
    frame: &AudioSpectrumFrame,
    filter: Option<&AuthorizedRule<s2_spec::AudioSpectrumScalar>>,
    wire_query: &WireQuery,
) -> Result<Option<Value>, S2Error> {
    if !matches_frame(filter, ||frame.to_scalar())? {return Ok(None);}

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

#[cfg(feature = "media")]
struct SpectrumWatchState {
    filter: Option<AuthorizedRule<s2_spec::AudioSpectrumScalar>>,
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
#[cfg(feature = "media")]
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

    let filter=match frame_filter_for_ring(Some(&spec.wire_query),engine.caller_ring){
        Ok(f)=>f, Err(e)=>return Box::pin(stream::once(async move{Err(e)})),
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
        filter,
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

            let row = match project_spectrum_frame(&frame, st.filter.as_ref(), &st.spec.wire_query) {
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

#[cfg(feature = "media")]
pub(crate) fn frame_filter<T:Queryable>(query:Option<&WireQuery>)->Result<Option<AuthorizedRule<T>>,S2Error>{
    frame_filter_for_ring(query, TrustRing::Local)
}

#[cfg(feature = "media")]
fn frame_filter_for_ring<T:Queryable>(query:Option<&WireQuery>,ring:TrustRing)->Result<Option<AuthorizedRule<T>>,S2Error>{
    let Some(query) = query else {return Ok(None)};
    let predicate = WireQuery{ select:None, ..query.clone() };
    if predicate==WireQuery::default(){return Ok(None)}
    permit_for_ring::<T>(CanonicalDomain::Capabilities,ring,&CapabilityPolicy::default()).compile(&predicate).map(Some).map_err(|e|query_error(T::NAME,e))
}

#[cfg(feature = "media")]
pub(crate) fn matches_frame<T:Queryable>(filter: Option<&AuthorizedRule<T>>, scalar:impl FnOnce()->T)->Result<bool,S2Error>{
    match filter {
        None=>Ok(true),
        Some(rule)=>rule.matches(&scalar()).map_err(|e|query_error(T::NAME,e)),
    }
}

#[cfg(feature = "media")]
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

#[cfg(feature = "media")]
struct DisplayRawWatchState {
    filter: Option<AuthorizedRule<s2_spec::DisplayPreviewScalar>>,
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
#[cfg(feature = "media")]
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

    let filter=match frame_filter_for_ring(Some(&spec.wire_query),engine.caller_ring){
        Ok(f)=>f, Err(e)=>return Box::pin(stream::once(async move{Err(e)})),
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
        filter,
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

            match matches_frame(st.filter.as_ref(), ||packet.frame.to_scalar()) {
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
#[cfg(feature = "media")]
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
    monitors: Option<Vec<(String, MonitorSnap)>>,
    services: Option<Vec<(String, ServiceSnap)>>,
    devices: Option<Vec<(String, DeviceSnap)>>,
    sockets: Option<Vec<(String, SocketSnap)>>,
    audio_devices: Option<Vec<(String, AudioDeviceSnap)>>,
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

// Missing probes leave their category untouched. An empty, successful probe is a real removal.
struct EventViews {
    monitors:KeyedView<String, MonitorSnap>,
    services:KeyedView<String, ServiceSnap>,
    devices:KeyedView<String, DeviceSnap>,
    sockets:KeyedView<String, SocketSnap>,
    audio_devices:KeyedView<String, AudioDeviceSnap>,
}

impl EventViews {
    fn new()->Self{
        Self{
            monitors:KeyedView::new(MAX_WATCH_ROWS),
            services:KeyedView::new(MAX_WATCH_ROWS),
            devices:KeyedView::new(MAX_WATCH_ROWS),
            sockets:KeyedView::new(MAX_WATCH_ROWS),
            audio_devices:KeyedView::new(MAX_WATCH_ROWS),
        }
    }

    fn reconcile(&mut self, next:SystemEventsBaseline,ts_ms:u64,id_counter:&mut u64)->Result<Vec<SystemEventRecord>,S2Error>{
        let mut events=Vec::new();
        macro_rules! changes {
            ($field:ident,$category:literal,$source:literal,$describe:expr)=>{
                if let Some(rows)=next.$field && let Some(KeyedChange::Batch(batch))=self.$field.refresh(CompleteSnapshot::new(rows)).map_err(|e|query_error($category,e))?{
                    for delta in batch{
                        let (target,old,new)=match delta {
                            Delta::Entered((k,v))=>(k,None,Some(v)),
                            Delta::Exited((k,v))=>(k,Some(v),None),
                            Delta::Modified{before:(_,old),after:(k,new)}=>(k,Some(old),Some(new)),
                        };
                        let (event,detail)=($describe)(old,new);
                        *id_counter+=1;
                        events.push(SystemEventRecord{
                            id:format!("ev-{ts_ms}-{}",*id_counter),ts_ms,
                            category:$category.into(),source:concat!("reconcile/",$source).into(),
                            target,event:event.into(),detail,
                        });
                    }
                }
            };
        }
        changes!(monitors,"display.monitor","display.monitors",|old:Option<MonitorSnap>,new:Option<MonitorSnap>|match (old,new){
            (None,Some(m))=>("connect",format!("{} ({}x{}@{}Hz)",m.name,m.width,m.height,m.refresh_hz)),
            (Some(_),Some(m))=>("changed",format!("{} ({}x{}@{}Hz, primary={})",m.name,m.width,m.height,m.refresh_hz,m.primary)),
            (Some(m),None)=>("disconnect",format!("{} disconnected",m.name)),
            _=>unreachable!(),
        });
        changes!(services,"service","services",|old:Option<ServiceSnap>,new:Option<ServiceSnap>|match (old,new){
            (None,Some(s))=>("added",format!("{} ({:?})",s.display_name,s.status)),
            (Some(s),None)=>("removed",format!("{} removed",s.display_name)),
            (Some(o),Some(s)) if (o.status==ServiceStatus::up)!=(s.status==ServiceStatus::up)=>{
                let event=if s.status==ServiceStatus::up{"started"}else{"stopped"};
                (event,format!("{} {event} ({:?} -> {:?})",s.display_name,o.status,s.status))
            },
            (Some(_),Some(s))=>("changed",format!("{} changed (status={:?}, start_mode={:?}, pid={:?})",s.display_name,s.status,s.start_mode,s.pid)),
            _=>unreachable!(),
        });
        changes!(devices,"device","devices",|old:Option<DeviceSnap>,new:Option<DeviceSnap>|match (old,new){
            (None,Some(d))=>("connect",format!("{} ({:?})",d.name,d.class)),
            (Some(d),None)=>("disconnect",format!("{} disconnected",d.name)),
            (Some(_),Some(d))=>("changed",format!("{} (binding={:?}, problem_code={})",d.name,d.binding,d.problem_code)),
            _=>unreachable!(),
        });
        changes!(sockets,"socket","sockets",|old:Option<SocketSnap>,new:Option<SocketSnap>|match (old,new){
            (None,Some(s))=>("added",format!("{:?} {}:{} ({})",s.protocol,s.local_addr,s.port,s.process_name)),
            (Some(s),None)=>("removed",format!("{:?} {}:{} ({}) closed",s.protocol,s.local_addr,s.port,s.process_name)),
            (Some(_),Some(s))=>("changed",format!("{:?} {}:{} ({}, state={:?})",s.protocol,s.local_addr,s.port,s.process_name,s.state)),
            _=>unreachable!(),
        });
        changes!(audio_devices,"audio.device","audio.devices",|old:Option<AudioDeviceSnap>,new:Option<AudioDeviceSnap>|match (old,new){
            (None,Some(a))=>(if a.connected{"connect"}else{"changed"},format!("{} ({:?})",a.name,a.direction)),
            (Some(a),None)=>("disconnect",format!("{} disconnected",a.name)),
            (Some(o),Some(a)) if !o.connected&&a.connected=>("connect",format!("{} ({:?}) connected",a.name,a.direction)),
            (Some(o),Some(a)) if o.connected&&!a.connected=>("disconnect",format!("{} ({:?}) disconnected",a.name,a.direction)),
            (Some(o),Some(a)) if !o.is_default&&a.is_default=>("default_changed",format!("{} set as default {:?}",a.name,a.direction)),
            (Some(_),Some(a))=>("changed",format!("{} (volume={:.2}, muted={})",a.name,a.volume_milli as f64/1000.0,a.muted)),
            _=>unreachable!(),
        });
        Ok(events)
    }
}

use linqr::prelude::{Router, SubId};
use std::collections::HashMap;
use std::sync::{Mutex, Weak};
use tokio::sync::mpsc;

pub(super) type WatchStream = Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>>;
type Batch = VecDeque<S2StreamEvent>;
type Shared<T> = Arc<Mutex<Group<T>>>;
type WeakGroup<T> = Weak<Mutex<Group<T>>>;
type Samplers<T> = Mutex<HashMap<(Duration, Option<String>), WeakGroup<T>>>;

#[derive(Default)]
pub(super) struct WatchHubs {
    services: Samplers<s2_spec::ServiceRecord>,
    processes: Samplers<s2_spec::ProcessRecord>,
    sockets: Samplers<s2_spec::SocketBinding>,
    events: Samplers<SystemEventRecord>,
}

struct Client<T: Queryable> {
    selection: Selection<T>,
    no_initial: bool,
    tx: mpsc::Sender<Result<Batch, S2Error>>,
    batch: Batch,
}

struct Group<T: Queryable> {
    domain: &'static str,
    router: Router<T>,
    clients: HashMap<SubId, Client<T>>,
    current: Option<Vec<T>>,
    task: Option<tokio::task::AbortHandle>,
    failed: bool,
}

impl<T: Queryable> Drop for Group<T> {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct Lease<T: Queryable> {
    group: Shared<T>,
    id: SubId,
}

impl<T: Queryable> Drop for Lease<T> {
    fn drop(&mut self) {
        let mut g = self.group.lock().unwrap();
        g.clients.remove(&self.id);
        g.router.unsubscribe(self.id);
        if g.clients.is_empty() {
            g.failed = true;
            if let Some(task) = g.task.take() {
                task.abort();
            }
        }
    }
}

fn event(
    domain: &str,
    timestamp_ms: u64,
    event: StreamEventKind,
    (key, row): (String, Value),
) -> S2StreamEvent {
    S2StreamEvent {
        seq: 0,
        timestamp_ms,
        domain: domain.into(),
        event,
        key,
        row,
        changed_fields: vec![],
    }
}

impl<T: Queryable> Client<T> {
    fn initial(&mut self, domain: &str, rows: &[T]) -> Result<(), S2Error> {
        if !self.no_initial {
            let ts = now_epoch_ms();
            for pair in self.selection.snapshot(rows)? {
                self.batch
                    .push_back(event(domain, ts, StreamEventKind::snapshot, pair));
            }
        }
        Ok(())
    }

    fn change(
        &mut self,
        domain: &str,
        ts: u64,
        before: Option<&T>,
        after: Option<&T>,
    ) -> Result<(), S2Error> {
        let s = &self.selection;
        let split = |(_, v)| split_row(v, s.key, s.hidden);
        let Some(delta) = s
            .plan
            .change(before, after)
            .map_err(|e| query_error(domain, e))?
        else {
            return Ok(());
        };
        let item = match delta {
            Delta::Entered(row) => event(domain, ts, StreamEventKind::added, split(row)?),
            Delta::Exited(row) => event(domain, ts, StreamEventKind::removed, split(row)?),
            Delta::Modified { before, after } => {
                let old = split(before)?.1;
                let mut item = event(domain, ts, StreamEventKind::changed, split(after)?);
                item.changed_fields = diff_changed_fields(&old, &item.row);
                item
            }
        };
        self.batch.push_back(item);
        Ok(())
    }
}

impl<T: Queryable> Group<T> {
    fn route(&mut self, ts: u64, before: Option<&T>, after: Option<&T>) -> Result<(), S2Error> {
        for (id, _) in self
            .router
            .route_cdc(before, after)
            .map_err(|e| query_error(self.domain, e))?
        {
            if let Some(c) = self.clients.get_mut(&id) {
                c.change(self.domain, ts, before, after)?;
            }
        }
        Ok(())
    }

    fn flush(&mut self) {
        self.clients.retain(|id, c| {
            if c.batch.is_empty() || c.tx.try_send(Ok(std::mem::take(&mut c.batch))).is_ok() {
                return true;
            }
            self.router.unsubscribe(*id);
            false
        });
        if self.clients.is_empty() {
            self.failed = true;
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }

    fn baseline(&mut self, rows: Vec<T>) -> Result<(), S2Error> {
        for c in self.clients.values_mut() {
            c.initial(self.domain, &rows)?;
        }
        self.current = Some(rows);
        self.flush();
        Ok(())
    }
}

fn subscribe<T, F, Fut>(
    hub: &Samplers<T>,
    domain: &'static str,
    spec: &WatchSpec,
    selection: Selection<T>,
    start: F,
) -> Result<WatchStream, S2Error>
where
    T: Queryable + Send + Sync + 'static,
    F: FnOnce(WeakGroup<T>) -> Fut,
    Fut: std::future::Future<Output = Result<(), S2Error>> + Send + 'static,
{
    if spec.take == Some(0) || spec.within.is_some_and(|d| d.is_zero()) {
        return Ok(Box::pin(stream::empty()));
    }
    let mut registry = hub.lock().unwrap();
    registry.retain(|_, g| g.strong_count() > 0);
    let key = (spec.interval, spec.point_key.clone());
    let group = registry
        .get(&key)
        .and_then(Weak::upgrade)
        .filter(|g| !g.lock().unwrap().failed)
        .unwrap_or_else(|| {
            let group = Arc::new(Mutex::new(Group {
                domain,
                router: Router::new(),
                clients: HashMap::new(),
                current: None,
                task: None,
                failed: false,
            }));
            registry.insert(key, Arc::downgrade(&group));
            group
        });
    let mut g = group.lock().unwrap();
    let (tx, rx) = mpsc::channel(4);
    let mut client = Client {
        selection,
        no_initial: spec.no_initial,
        tx,
        batch: Batch::new(),
    };
    if let Some(rows) = &g.current {
        client.initial(domain, rows)?;
    }
    let id = client
        .selection
        .plan
        .subscribe(&mut g.router)
        .map_err(|e| query_error(domain, e))?;
    g.clients.insert(id, client);
    g.flush();
    if g.task.is_none() {
        let weak = Arc::downgrade(&group);
        let pump = start(weak.clone());
        g.task = Some(
            tokio::spawn(async move {
                let result = pump.await;
                if let Some(group) = weak.upgrade() {
                    let mut g = group.lock().unwrap();
                    g.failed = true;
                    let message = result
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "Watch source closed".into());
                    for (_, c) in g.clients.drain() {
                        let _ = c.tx.try_send(Err(query_error(domain, &message)));
                    }
                }
            })
            .abort_handle(),
        );
    }
    drop(g);
    let lease = Lease { group, id };
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let take = spec.take.unwrap_or(usize::MAX);
    Ok(Box::pin(stream::try_unfold(
        (Some(lease), rx, Batch::new(), 0usize),
        move |(mut lease, mut rx, mut batch, mut seq)| async move {
            if seq >= take || deadline.is_some_and(|d| d <= tokio::time::Instant::now()) {
                return Ok(None);
            }
            if batch.is_empty() {
                let next = if let Some(end) = deadline {
                    let Ok(result) = tokio::time::timeout_at(end, rx.recv()).await else {
                        return Ok(None);
                    };
                    result
                } else {
                    rx.recv().await
                };
                batch = next.ok_or_else(|| {
                    query_error(
                        domain,
                        "Watch consumer fell behind. Reconnect for a new baseline.",
                    )
                })??;
            }
            let mut item = batch.pop_front().expect("nonempty watch batch");
            seq += 1;
            item.seq = seq as u64;
            if seq == take {
                lease.take();
            }
            Ok(Some((item, (lease, rx, batch, seq))))
        },
    )))
}

async fn sample<T: Queryable + Clone + PartialEq + Send + Sync + 'static>(
    weak: WeakGroup<T>,
    interval: Duration,
    read: impl Fn() -> Result<Vec<T>, S2Error> + Send + Sync + 'static,
    key: fn(&T) -> String,
    service: Option<Arc<dyn PlatformAdapter>>,
) -> Result<(), S2Error> {
    let read = Arc::new(read);
    let mut view = KeyedView::new(MAX_WATCH_ROWS);
    loop {
        let source = read.clone();
        let rows = tokio::task::spawn_blocking(move || source())
            .await
            .map_err(|e| S2Error::Adapter(e.to_string()))??;
        let pairs = rows.iter().map(|r| (key(r), r.clone())).collect::<Vec<_>>();
        let change = view
            .refresh(CompleteSnapshot::new(pairs))
            .map_err(|e| query_error(T::NAME, e))?;
        {
            let Some(group) = weak.upgrade() else {
                return Ok(());
            };
            let mut g = group.lock().unwrap();
            match change {
                Some(KeyedChange::Baseline(_)) => g.baseline(rows)?,
                Some(KeyedChange::Batch(batch)) => {
                    let ts = now_epoch_ms();
                    for delta in batch {
                        match delta {
                            Delta::Entered((_, new)) => g.route(ts, None, Some(&new))?,
                            Delta::Exited((_, old)) => g.route(ts, Some(&old), None)?,
                            Delta::Modified {
                                before: (_, old),
                                after: (_, new),
                            } => g.route(ts, Some(&old), Some(&new))?,
                        }
                    }
                    g.current = Some(rows);
                    g.flush();
                }
                None => {}
            }
        }
        if let Some(adapter) = service.clone() {
            // Blocking OS waits cannot be aborted by Tokio. Bound the final wait
            // without shortening the requested fallback sampling cadence.
            let end = tokio::time::Instant::now() + interval;
            loop {
                let wait = end
                    .saturating_duration_since(tokio::time::Instant::now())
                    .min(Duration::from_millis(250));
                if wait.is_zero() {
                    break;
                }
                let source = adapter.clone();
                let notified = tokio::task::spawn_blocking(move || source.wait_service_event(wait))
                    .await
                    .map_err(|e| S2Error::Adapter(e.to_string()))?;
                if notified {
                    break;
                }
            }
        } else {
            tokio::time::sleep(interval).await;
        }
    }
}

fn shared_inventory(
    engine: &S2Engine,
    spec: &WatchSpec,
    ring: TrustRing,
    read_only: bool,
) -> Result<WatchStream, S2Error> {
    use s2_spec::*;
    let d = spec.domain;
    let policy = engine.policy();
    for verb in [PolicyVerb::Read, PolicyVerb::Stream] {
        policy
            .check(
                &format!("system.telemetry.{}", d.name()),
                verb,
                ring,
                read_only,
            )
            .map_err(|e| S2Error::PolicyDenied(Box::new(e)))?;
    }
    let adapter = engine.adapter().clone();
    let point = spec.point_key.clone();
    let interval = spec.interval.max(Duration::from_millis(10));
    macro_rules! watch {
        ($hub:ident,$read:expr,$key:expr,$wait:expr) => {{
            let selection =
                Selection::with_permit(&spec.wire_query, permit_for_ring(d, ring, &policy))?;
            let wait = $wait;
            subscribe(
                &engine.watch_hubs.$hub,
                d.name(),
                spec,
                selection,
                move |weak| sample(weak, interval, $read, $key, wait),
            )
        }};
    }
    match d {
        CanonicalDomain::Services => watch!(
            services,
            move || adapter.services(point.as_deref()),
            |r| r.id.clone(),
            Some(adapter.clone())
        ),
        CanonicalDomain::Processes => watch!(
            processes,
            move || {
                let mut rows = adapter.processes()?;
                if let Some(id) = &point {
                    rows.retain(|r| id.parse().ok() == Some(r.id));
                }
                Ok(rows)
            },
            |r| r.id.to_string(),
            None
        ),
        CanonicalDomain::Sockets => watch!(
            sockets,
            move || {
                let mut rows = adapter.sockets()?;
                if let Some(id) = &point {
                    rows.retain(|r| id.eq_ignore_ascii_case(&r.id));
                }
                Ok(rows)
            },
            |r| r.id.clone(),
            None
        ),
        _ => unreachable!(),
    }
}
/// Multiplex native arrivals and reconciled OS transitions per cadence.
/// Each arrival is a fresh insert, even when two projections are identical.
pub fn stream_system_events(engine: Arc<S2Engine>, spec: WatchSpec) -> WatchStream {
    let start = || {
        engine.check_policy(
            "system.events",
            s2_spec::PolicyVerb::Stream,
            engine.caller_ring,
            engine.caller_read_only,
        )?;
        let selection = Selection::with_permit(
            &spec.wire_query,
            permit_for_ring(
                CanonicalDomain::Capabilities,
                engine.caller_ring,
                &engine.policy(),
            ),
        )?;
        let adapter = engine.adapter().clone();
        let interval = spec.interval.max(Duration::from_millis(250));
        subscribe(
            &engine.watch_hubs.events,
            "system.events",
            &spec,
            selection,
            move |weak| {
                let rx = adapter.subscribe_system_events();
                system_pump(weak, adapter, rx, interval)
            },
        )
    };
    start().unwrap_or_else(watch_error)
}

fn watch_error(e: S2Error) -> WatchStream {
    Box::pin(stream::once(async move { Err(e) }))
}

async fn system_pump(
    weak: WeakGroup<SystemEventRecord>,
    adapter: Arc<dyn PlatformAdapter>,
    mut rx: Option<broadcast::Receiver<SystemEventRecord>>,
    interval: Duration,
) -> Result<(), S2Error> {
    let mut views = EventViews::new();
    let mut counter = 0;
    let mut timer = tokio::time::interval(interval);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut initial = true;
    loop {
        let arrivals = tokio::select! {
            incoming=async {match &mut rx{
                Some(r)=>r.recv().await,
                None=>std::future::pending().await,
            }},if !initial=>match incoming{
                Ok(rec)=>vec![rec],
                Err(broadcast::error::RecvError::Closed)=>{rx=None;continue}
                Err(broadcast::error::RecvError::Lagged(_))=>{
                    // Keep the receiver at its oldest retained arrival, but never
                    // derive topology changes across the missing history.
                    views=EventViews::new();
                    timer.reset_immediately();
                    continue
                }
            },
            _=timer.tick()=>{
                let source=adapter.clone();
                let audio=rx.is_none();
                let base=tokio::task::spawn_blocking(move||capture_system_events_baseline(source.as_ref(),audio)).await.map_err(|e|S2Error::Adapter(e.to_string()))?;
                views.reconcile(base,now_epoch_ms(),&mut counter)?
            }
        };
        let Some(group) = weak.upgrade() else {
            return Ok(());
        };
        let mut g = group.lock().unwrap();
        if initial {
            initial = false;
            let ts = now_epoch_ms();
            counter += 1;
            g.baseline(vec![SystemEventRecord{
                id:format!("ev-{ts}-{counter}"),ts_ms:ts,category:"system".into(),event:"ready".into(),target:"system.events".into(),
                detail:"Monitoring OS events (audio.device, display.monitor, appearance, service, device, socket)".into(),
                source:adapter.info().adapter_id,
            }])?;
            continue;
        }
        for mut rec in arrivals {
            if rec.ts_ms == 0 {
                rec.ts_ms = now_epoch_ms();
            }
            if rec.id.is_empty() {
                counter += 1;
                rec.id = format!("ev-{}-{counter}", rec.ts_ms);
            }
            g.route(rec.ts_ms, None, Some(&rec))?;
        }
        g.flush();
    }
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
    let Some(target) = spec.namespace.clone() else {
        return Box::pin(stream::once(async {
            Err(S2Error::Parse {
                message: "missing namespace target in watch specification".into(),
                hint: "Try `s2 watch events`, `s2 watch audio.devices`, `s2 watch display.monitors`, `s2 watch appearance`, or `s2 watch clipboard`.".into(),
            })
        }));
    };

    if target.canonical == crate::transitions::DOMAIN {
        return crate::transitions::subscribe(engine.clone(), spec, engine.caller_ring, engine.caller_read_only);
    }
    if target.canonical == "system.events" {
        return stream_system_events(engine, spec);
    }

    inventory_stream(engine.clone(),spec,engine.caller_ring,engine.caller_read_only)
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

/// Starts a reactive stream over `spec.domain`, filtering complete typed snapshots
/// and diffing keyed rows across ticks to emit `snapshot`, `added`, `changed`, and `removed` events.
pub fn stream_watch(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    #[cfg(not(feature = "media"))]
    if spec.pipeline.is_some() || spec.display.is_some() || spec.spectrum.is_some() {
        return watch_error(S2Error::Adapter("Capture and playback require the media feature".into()));
    }
    #[cfg(feature = "media")]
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
    #[cfg(feature = "media")]
    if spec.spectrum.is_some() {
        return stream_audio_spectrum(engine, spec);
    }
    #[cfg(feature = "media")]
    if spec.display.is_some() {
        return stream_display_capture(engine, spec);
    }
    if let Some(Temporal::Rate{duration,at_least})=spec.temporal{
        if at_least==0 || at_least>crate::transitions::WINDOW_CAP || duration.is_zero(){
            return watch_error(query_error("window","Invalid rate threshold or duration"))
        }
        let mut raw=spec;
        let take=raw.take.take();
        raw.temporal=None;
        raw.no_initial=true;
        return crate::transitions::rate(stream_watch(engine,raw),duration,at_least,take);
    }
    if spec.namespace.is_some() {
        return stream_namespace_events(engine, spec);
    }
    inventory_stream(engine.clone(),spec,engine.caller_ring,engine.caller_read_only)
}

// A metric that leaves the permitted selection has recovered or disappeared.
// Only one start instant per visible key is needed, regardless of sample rate.
#[derive(Default)]
struct Sustained {
    since: HashMap<String, (Option<linqr::prelude::Timestamp>, Value)>,
}

impl Sustained {
    fn apply(
        &mut self,
        input: linqr_stream::TimedInput<Rows>,
        duration: Duration,
    ) -> Result<Rows, S2Error> {
        use linqr_stream::TimedInput;
        match input {
            TimedInput::Arrival { at, row } => {
                if row.len() > MAX_WATCH_ROWS {
                    return Err(query_error("metrics", "Window capacity exceeded"));
                }
                let mut next = HashMap::with_capacity(row.len());
                for (key, value) in row {
                    let since = self
                        .since
                        .remove(&key)
                        .map(|(start, _)| start)
                        .unwrap_or(Some(at));
                    next.insert(key, (since, value));
                }
                self.since = next;
                Ok(Vec::new())
            }
            TimedInput::Tick(at) => {
                let mut fired = Rows::new();
                for (key, (since, value)) in &mut self.since {
                    if since.is_some_and(|start| {
                        i128::from(at.micros()) - i128::from(start.micros())
                            >= duration.as_micros() as i128
                    }) {
                        fired.push((key.clone(), value.clone()));
                        *since = None;
                    }
                }
                fired.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(fired)
            }
        }
    }
}

struct Inventory {
    sustained: Sustained,
    origin: tokio::time::Instant,
    read: ReadSnapshot,
    view: KeyedView<String, Value>,
    pending: VecDeque<S2StreamEvent>,
    seq: u64,
}

pub(super) fn inventory_stream(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
    ring: TrustRing,
    read_only: bool,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    if spec.namespace.is_none()
        && matches!(
            spec.domain,
            CanonicalDomain::Services | CanonicalDomain::Processes | CanonicalDomain::Sockets
        )
    {
        return shared_inventory(&engine, &spec, ring, read_only).unwrap_or_else(watch_error);
    }
    let deadline = spec.within.map(|d| tokio::time::Instant::now() + d);
    let domain = spec
        .namespace
        .as_ref()
        .map_or_else(|| spec.domain.name().to_owned(), |n| n.canonical.clone());
    let adapter = engine.adapter().clone();
    let read = match prepare_inventory(engine, &spec, ring, read_only) {
        Ok(r) => r,
        Err(e) => return Box::pin(stream::once(async move { Err(e) })),
    };
    let state = Inventory {
        sustained: Sustained::default(),
        origin: tokio::time::Instant::now(),
        read,
        view: KeyedView::new(MAX_WATCH_ROWS),
        pending: VecDeque::new(),
        seq: 0,
    };
    let bus = spec
        .namespace
        .as_ref()
        .map(|n| n.event_bus_namespace().to_owned());
    let services = spec.domain == CanonicalDomain::Services;
    let ordered = !spec.wire_query.order_by.is_empty();
    let interval = spec.interval.max(Duration::from_millis(10));
    let stream = stream::try_unfold(state, move |mut st| {
        let (adapter, domain, bus) = (adapter.clone(), domain.clone(), bus.clone());
        async move {
            loop {
                if spec.take.is_some_and(|max| st.seq >= max as u64) {
                    return Ok(None);
                }
                if let Some(mut item) = st.pending.pop_front() {
                    st.seq += 1;
                    item.seq = st.seq;
                    return Ok(Some((item, st)));
                }
                if st.view.has_baseline() {
                    let wait = deadline.map_or(interval, |d| {
                        interval.min(d.saturating_duration_since(tokio::time::Instant::now()))
                    });
                    if bus.is_some() || services {
                        let adapter = adapter.clone();
                        let bus = bus.clone();
                        tokio::task::spawn_blocking(move || match bus {
                            Some(ns) => {
                                adapter.wait_namespace_event(&ns, wait);
                            }
                            None => {
                                adapter.wait_service_event(wait);
                            }
                        })
                        .await
                        .map_err(|e| S2Error::Adapter(e.to_string()))?;
                    } else {
                        tokio::time::sleep(wait).await;
                    }
                }
                if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                    return Ok(None);
                }
                let read = st.read.clone();
                let rows = tokio::task::spawn_blocking(move || read())
                    .await
                    .map_err(|e| S2Error::Adapter(e.to_string()))??;
                // KeyedView returns the baseline in key order. Preserve the requested
                // presentation order only for the initial emission, after validation.
                let initial =
                    (ordered && !spec.no_initial && !st.view.has_baseline()).then(|| rows.clone());
                if let Some(Temporal::Sustained(duration)) = spec.temporal {
                    use linqr_stream::TimedInput;
                    // Validate keys, duplicate rows and capacity before advancing time.
                    st.view
                        .refresh(CompleteSnapshot::new(rows.clone()))
                        .map_err(|e| query_error(&domain, e))?;
                    let now = linqr::prelude::Timestamp::from_micros(
                        st.origin.elapsed().as_micros() as i64,
                    );
                    st.sustained
                        .apply(TimedInput::arrival(now, rows), duration)?;
                    for pair in st.sustained.apply(TimedInput::tick(now), duration)? {
                        st.pending.push_back(event(
                            &domain,
                            now_epoch_ms(),
                            StreamEventKind::changed,
                            pair,
                        ));
                    }
                    continue;
                }
                let Some(change) = st
                    .view
                    .refresh(CompleteSnapshot::new(rows))
                    .map_err(|e| query_error(&domain, e))?
                else {
                    continue;
                };
                let timestamp_ms = now_epoch_ms();
                let mut emit = |event, (key, row), changed_fields| {
                    st.pending.push_back(S2StreamEvent {
                        seq: 0,
                        timestamp_ms,
                        domain: domain.clone(),
                        event,
                        key,
                        changed_fields,
                        row,
                    })
                };
                match change {
                    KeyedChange::Baseline(rows) => {
                        if !spec.no_initial {
                            for pair in initial.unwrap_or(rows) {
                                emit(StreamEventKind::snapshot, pair, vec![]);
                            }
                        }
                    }
                    KeyedChange::Batch(batch) => {
                        for delta in batch {
                            match delta {
                                Delta::Entered(pair) => emit(StreamEventKind::added, pair, vec![]),
                                Delta::Exited(pair) => emit(StreamEventKind::removed, pair, vec![]),
                                Delta::Modified { before, after } => {
                                    let fields = diff_changed_fields(&before.1, &after.1);
                                    emit(StreamEventKind::changed, after, fields)
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    Box::pin(stream::unfold(
        Box::pin(stream),
        move |mut events| async move {
            let event = if let Some(until) = deadline {
                tokio::time::timeout_at(until, events.next()).await.ok()??
            } else {
                events.next().await?
            };
            Some((event, events))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, parse_domain_query_str};
    use s2_spec::ServiceRecord;

    mod window {
        use super::*;
        use linqr::prelude::Timestamp;
        use linqr_stream::TimedInput;

        #[test]
        fn sustained_threshold_cancels_when_metric_recovers_before_deadline() {
            let mut state = Sustained::default();
            let duration = Duration::from_micros(10);
            let sample = |us, high| {
                TimedInput::arrival(
                    Timestamp::from_micros(us),
                    if high {
                        vec![("cpu".into(), serde_json::json!({"value":90}))]
                    } else {
                        vec![]
                    },
                )
            };
            let tick = |us| TimedInput::tick(Timestamp::from_micros(us));
            for input in [
                sample(0, true),
                tick(0),
                sample(9, false),
                tick(10),
                sample(11, true),
                tick(20),
            ] {
                assert!(state.apply(input, duration).unwrap().is_empty());
            }
            assert_eq!(state.apply(tick(21), duration).unwrap()[0].0, "cpu");
            assert!(state.apply(tick(30), duration).unwrap().is_empty());
            let spec = crate::parse_watch_query_str(
                CanonicalDomain::Metrics,
                "where current_value > 80 for 10s within 1m",
            )
            .unwrap();
            assert_eq!(
                spec.temporal,
                Some(Temporal::Sustained(Duration::from_secs(10)))
            );
            assert_eq!(spec.within, Some(Duration::from_secs(60)));
        }
    }

    #[tokio::test]
    async fn shared_router_fans_out_single_poll_to_multiple_subscribers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let polls = Arc::new(AtomicUsize::new(0));
        let hub = Samplers::<ServiceRecord>::default();
        let spec = WatchSpec::new(CanonicalDomain::Services);
        let attach = || {
            let count = polls.clone();
            subscribe(
                &hub,
                "services",
                &spec,
                Selection::new(&spec.wire_query).unwrap(),
                |weak| {
                    sample(
                        weak,
                        Duration::from_secs(3600),
                        move || {
                            count.fetch_add(1, Ordering::SeqCst);
                            FixtureAdapter.services(None)
                        },
                        |s| s.id.clone(),
                        None,
                    )
                },
            )
            .unwrap()
        };
        let (mut a, mut b, mut c) = (attach(), attach(), attach());
        let (x, y, z) = tokio::join!(a.next(), b.next(), c.next());
        let first = x.unwrap().unwrap();
        assert_eq!(first.key, y.unwrap().unwrap().key);
        assert_eq!(first.key, z.unwrap().unwrap().key);
        assert_eq!(first.key, attach().next().await.unwrap().unwrap().key);
        assert_eq!(polls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn dropping_last_subscriber_stops_backing_sampler() {
        let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));
        let mut spec = WatchSpec::new(CanonicalDomain::Processes);
        spec.interval = Duration::from_secs(3600);
        let mut a = engine.watch(spec.clone());
        let b = engine.watch(spec);
        a.next().await.unwrap().unwrap();
        let group = engine
            .watch_hubs
            .processes
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .upgrade()
            .unwrap();
        let task = group.lock().unwrap().task.clone().unwrap();
        drop(a);
        assert_eq!(group.lock().unwrap().clients.len(), 1);
        assert!(!task.is_finished());
        drop(b);
        assert!(group.lock().unwrap().clients.is_empty());
        tokio::task::yield_now().await;
        assert!(task.is_finished());
    }

    #[tokio::test]
    async fn editing_unselected_or_veiled_field_is_silent_for_subscriber() {
        let hub = Samplers::<ServiceRecord>::default();
        let mut spec = WatchSpec::new(CanonicalDomain::Services);
        spec.no_initial = true;
        spec.wire_query.select = Some(vec!["account".into(), "display_name".into()]);
        let policy = CapabilityPolicy::for_posture(s2_spec::PolicyPosture::OpenLanRead);
        let selection = Selection::with_permit(
            &spec.wire_query,
            permit_for_ring(spec.domain, TrustRing::Lan, &policy),
        )
        .unwrap();
        let mut sub = subscribe(&hub, "services", &spec, selection, |_| {
            std::future::pending()
        })
        .unwrap();
        let group = hub
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .upgrade()
            .unwrap();
        let first = FixtureAdapter.services(None).unwrap().remove(0);
        let mut second = first.clone();
        second.account = "private-change".into();
        second.working_set_mb += 1;
        let mut third = second.clone();
        third.display_name.push_str("-changed");
        {
            let mut g = group.lock().unwrap();
            g.baseline(vec![first.clone()]).unwrap();
            g.route(1, Some(&first), Some(&second)).unwrap();
            assert!(g.clients.values().all(|c| c.batch.is_empty()));
            g.route(2, Some(&second), Some(&third)).unwrap();
            g.flush();
        }
        let item = sub.next().await.unwrap().unwrap();
        assert_eq!(item.seq, 1);
        assert_eq!(item.changed_fields, ["display_name"]);
        assert!(!item.row.to_string().contains("private-change"));
    }

    #[test]
    fn ordered_inventory_preserves_hidden_keys_and_rejects_partial_snapshots() {
        let mut query = parse_domain_query_str(
            CanonicalDomain::Services,
            "orderby working_set_mb desc select status",
        )
        .unwrap()
        .wire_query;
        let permit = || permit_for_ring(CanonicalDomain::Services, TrustRing::Local, &CapabilityPolicy::default());
        let read = inventory_reader(permit(), &query, || FixtureAdapter.services(None)).unwrap();
        let rows = read().unwrap();
        assert!(rows.iter().all(|(_, row)| row.get("id").is_none()));
        assert!(rows.iter().any(|(id, _)| id == "EventLog"));

        let overflow = inventory_reader(permit(), &query, || {
            let service = FixtureAdapter.services(None)?.remove(0);
            Ok(vec![service; MAX_WATCH_ROWS + 1])
        })
        .unwrap();
        assert!(matches!(
            overflow(),
            Err(S2Error::Query { message, .. }) if message.contains("row limit")
        ));

        query.take = Some(1);
        assert!(inventory_reader::<ServiceRecord>(permit(), &query, || unreachable!()).is_err());
    }
}
