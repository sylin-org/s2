//! Static execution and presentation contracts. Provider availability is live evidence.
use crate::{ParamSpec, PolicyVerb, ValueType};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitMode {
    Immediate,
    PreviewByDefaultApply,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElevationHint {
    None,
    MachineAdmin,
}

/// Borrowed counterpart of the wire ParamSpec. Position is the declaration order.
#[derive(Clone, Copy, Debug)]
pub struct StaticParam {
    pub name: &'static str,
    pub value_type: ParamType,
    pub required: bool,
    pub default: Option<&'static str>,
    pub description: &'static str,
}
#[derive(Clone, Copy, Debug)]
pub enum ParamType {
    Float { min: f64, max: f64 },
    Bool,
    String,
    Color,
    Path,
    Host,
    MimeBlob,
    Enum { values: &'static [&'static str] },
    Ref { collection: &'static str },
}
pub(crate) fn parameters(params: &[StaticParam]) -> Vec<ParamSpec> {
    params
        .iter()
        .enumerate()
        .map(|(position, p)| ParamSpec {
            position,
            name: p.name.into(),
            required: p.required,
            default: p.default.map(String::from),
            description: p.description.into(),
            value_type: match p.value_type {
                ParamType::Float { min, max } => ValueType::Float { min, max },
                ParamType::Enum { values } => ValueType::Enum {
                    values: values.iter().map(|v| v.to_string()).collect(),
                },
                ParamType::Ref { collection } => ValueType::Ref {
                    collection: collection.into(),
                },
                ParamType::Bool => ValueType::Bool,
                ParamType::String => ValueType::String,
                ParamType::Color => ValueType::Color,
                ParamType::Path => ValueType::Path,
                ParamType::Host => ValueType::Host,
                ParamType::MimeBlob => ValueType::MimeBlob,
            },
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Operation<N, P> {
    pub name: N,
    pub verb: PolicyVerb,
    pub commit_mode: CommitMode,
    pub elevation: ElevationHint,
    pub supports_restore: bool,
    pub params: P,
    pub summary: N,
}
pub type OperationSpec = Operation<&'static str, &'static [StaticParam]>;
pub type OperationDescriptor = Operation<String, Vec<ParamSpec>>;
impl OperationSpec {
    pub const fn new(name: &'static str, verb: PolicyVerb, summary: &'static str) -> Self {
        Self {
            name,
            verb,
            summary,
            commit_mode: CommitMode::Immediate,
            elevation: ElevationHint::None,
            supports_restore: false,
            params: &[],
        }
    }
    pub const fn preview(mut self, restore: bool) -> Self {
        self.commit_mode = CommitMode::PreviewByDefaultApply;
        self.supports_restore = restore;
        self
    }
    pub const fn admin(mut self) -> Self {
        self.elevation = ElevationHint::MachineAdmin;
        self
    }
    pub const fn params(mut self, params: &'static [StaticParam]) -> Self {
        self.params = params;
        self
    }
    pub fn descriptor(&self) -> OperationDescriptor {
        Operation {
            name: self.name.into(),
            verb: self.verb,
            commit_mode: self.commit_mode,
            elevation: self.elevation,
            supports_restore: self.supports_restore,
            params: parameters(self.params),
            summary: self.summary.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchKind {
    State,
    Events,
    Keyed,
    PlaybackSpectrum,
    RecordingSpectrum,
    Capture,
    Preview,
    Console,
    PlaybackSamples,
    RecordingSamples,
}
#[derive(Clone, Copy, Debug)]
pub struct WatchContract {
    pub kind: WatchKind,
    pub interval: Duration,
    pub keyed: bool,
    pub stream_source: Option<&'static str>,
    pub snapshot: Option<&'static str>,
}
impl WatchContract {
    pub const DEFAULT: Duration = Duration::from_millis(500);
    pub const fn new(kind: WatchKind) -> Self {
        Self {
            kind,
            interval: Self::DEFAULT,
            keyed: matches!(kind, WatchKind::Keyed),
            stream_source: None,
            snapshot: None,
        }
    }
    pub const fn every(mut self, ms: u64) -> Self {
        self.interval = Duration::from_millis(ms);
        self
    }
    pub const fn source(mut self, path: &'static str) -> Self {
        self.stream_source = Some(path);
        self
    }
    pub const fn snapshot(mut self, path: &'static str) -> Self {
        self.snapshot = Some(path);
        self
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct ProviderContract {
    pub inherits_from: Option<&'static str>,
    pub required_feature: Option<&'static str>,
    pub setup_items: &'static [&'static str],
    pub require_explicit_provider: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct PresentationHint {
    pub key_column: &'static str,
    pub default_columns: &'static [&'static str],
    pub next_cmds: &'static [&'static str],
}
