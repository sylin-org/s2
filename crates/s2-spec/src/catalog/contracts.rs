//! Static execution and presentation contracts. Provider availability is live evidence.
use crate::{ParamSpec, PolicyVerb, ValueType};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const SELECTION_COMPLETENESS_LIMIT: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetCardinality {
    Singleton,
    KeyedItem,
    Selection,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionRequirement {
    FilterOptional,
    FilterRequired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStrategy {
    Direct,
    SingleTransaction,
    PerItemSequential,
}

#[derive(Clone, Copy, Debug)]
pub struct ActionBinding {
    pub subject: &'static str,
    pub verb: &'static str,
    pub cardinality: TargetCardinality,
    pub action: &'static str,
    pub strategy: ExecutionStrategy,
    pub selection: Option<SelectionRequirement>,
    pub identity_columns: &'static [&'static str],
}
impl ActionBinding {
    pub(crate) const fn direct(
        subject: &'static str,
        verb: &'static str,
        action: &'static str,
        cardinality: TargetCardinality,
    ) -> Self {
        Self {
            subject,
            verb,
            cardinality,
            action,
            strategy: ExecutionStrategy::Direct,
            selection: None,
            identity_columns: &[],
        }
    }
    pub(crate) const fn selection(
        subject: &'static str,
        verb: &'static str,
        action: &'static str,
        strategy: ExecutionStrategy,
        filter: SelectionRequirement,
        identity_columns: &'static [&'static str],
    ) -> Self {
        Self {
            subject,
            verb,
            cardinality: TargetCardinality::Selection,
            action,
            strategy,
            selection: Some(filter),
            identity_columns,
        }
    }
    pub fn target(&self, subject: &crate::NamespacePath) -> Result<crate::NamespacePath, String> {
        if self.cardinality == TargetCardinality::KeyedItem {
            let key = subject.item_key.as_ref().ok_or("Missing item key")?;
            crate::NamespacePath::parse(&self.action.replace("/k.", &format!("[{key}].")))
        } else {
            crate::NamespacePath::parse(self.action)
        }
    }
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
    pub elevation: ElevationHint,
    pub params: P,
    pub summary: N,
}
pub type OperationSpec = Operation<&'static str, &'static [StaticParam]>;
pub type OperationDescriptor = Operation<String, Vec<ParamSpec>>;
impl OperationSpec {
    pub const fn on_path(name: &'static str, verb: PolicyVerb, summary: &'static str) -> Self {
        Self {
            name,
            verb,
            summary,
            elevation: ElevationHint::None,
            params: &[],
        }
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
            elevation: self.elevation,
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
