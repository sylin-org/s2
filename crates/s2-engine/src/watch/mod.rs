use crate::adapter::{PlatformAdapter, S2Error};
use crate::codec::S2OutputFormat;
#[cfg(feature = "media")]
use crate::display::{DisplayCaptureSubscription, DisplayStreamPacket};
#[cfg(feature = "media")]
use crate::dsp::AnalyzedTapSubscription;
use crate::linq_parser::S2Command;
pub use crate::linq_parser::parse_namespace_watch_query_str;
use crate::permits::permit_for_ring;
#[cfg(feature = "media")]
use crate::pipeline::{stream_file_image_raw, stream_file_media_raw};
use crate::pipeline_model::PipelineSpec;
use crate::{S2Engine, S2Response};
use futures_core::Stream;
use futures_util::{StreamExt, stream};
use linqr::entity::Queryable;
use linqr::ir::Delta;
use linqr::prelude::{LinqSource, Permit};
use linqr_stream::{CompleteSnapshot, KeyedChange, KeyedView};
#[cfg(feature = "media")]
use linqr_wire::AuthorizedRule;
use linqr_wire::{AllOrError, KeyedSelection, Questions};
use linqr_wire::{WireLimits, WireQuery, WireResponse};
#[cfg(feature = "media")]
use s2_spec::AudioSpectrumFrame;
use s2_spec::{
    AudioDirection, BindingState, CanonicalDomain, CapabilityPolicy, ConsoleDiffEvent,
    ConsoleScreen, DeviceClass, DisplayCaptureOptions, NamespacePath, NamespaceValue,
    S2StreamEvent, ServiceStartMode, ServiceStatus, SocketProto, SocketState, SpectrumOptions,
    StreamEventKind, SystemEventRecord, TrustRing,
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
            "system.audio.devices.playback" => Some("system.audio.devices.playback"),
            "system.audio.devices.recording" => Some("system.audio.devices.recording"),
            _ => crate::codec::s2_codec()
                .codec()
                .resolve_entity(self.fetch_canonical()),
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
    #[serde(
        with = "opt_duration_ms",
        skip_serializing_if = "Option::is_none",
        default
    )]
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

fn query_error(domain: &str, error: impl std::fmt::Display) -> S2Error {
    S2Error::Query {
        domain: domain.into(),
        message: error.to_string(),
        hint: format!(
            "Check fields with s2 describe {domain}. Watches require a complete selection."
        ),
    }
}

type Rows = Vec<(String, Value)>;

use linqr::prelude::{Router, SubId};
use std::collections::HashMap;
use std::sync::{Mutex, Weak};
use tokio::sync::mpsc;

pub(super) type WatchStream = Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>>;
fn watch_error(e: S2Error) -> WatchStream {
    Box::pin(stream::once(async move { Err(e) }))
}

/// Starts a reactive stream over `spec.domain`, filtering complete typed snapshots
/// and diffing keyed rows across ticks to emit `snapshot`, `added`, `changed`, and `removed` events.
pub fn stream_watch(
    engine: Arc<S2Engine>,
    spec: WatchSpec,
) -> Pin<Box<dyn Stream<Item = Result<S2StreamEvent, S2Error>> + Send>> {
    #[cfg(not(feature = "media"))]
    if spec.pipeline.is_some() || spec.display.is_some() || spec.spectrum.is_some() {
        return watch_error(S2Error::Adapter(
            "Capture and playback require the media feature".into(),
        ));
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
    if let Some(Temporal::Rate { duration, at_least }) = spec.temporal {
        if at_least == 0 || at_least > crate::transitions::WINDOW_CAP || duration.is_zero() {
            return watch_error(query_error("window", "Invalid rate threshold or duration"));
        }
        let mut raw = spec;
        let take = raw.take.take();
        raw.temporal = None;
        raw.no_initial = true;
        return crate::transitions::rate(stream_watch(engine, raw), duration, at_least, take);
    }
    if spec.namespace.is_some() {
        return stream_namespace_events(engine, spec);
    }
    inventory_stream(
        engine.clone(),
        spec,
        engine.caller_ring,
        engine.caller_read_only,
    )
}

mod inventory;
pub(crate) use inventory::{Selection, WatchHubs, inventory_stream};
pub use inventory::{stream_namespace_events, stream_system_events};
mod media;
pub use media::watch_console_stream;
#[cfg(feature = "media")]
pub(crate) use media::{frame_filter, matches_frame};
#[cfg(feature = "media")]
pub use media::{stream_audio_spectrum, stream_display_capture, stream_display_raw};
