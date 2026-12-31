use linqr::prelude::*;
use serde::{Deserialize, Serialize};
// ============================================================================
// Capability Namespace Metadata & Typed Models
// ============================================================================

#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum NamespaceKind {
    Subtree,
    Property,
    Collection,
    Action,
    Stream,
}

impl NamespaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Subtree => "subtree",
            Self::Property => "property",
            Self::Collection => "collection",
            Self::Action => "action",
            Self::Stream => "stream",
        }
    }
}

#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum NamespaceAccess {
    Ro,
    Rw,
    Exec,
}

impl NamespaceAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ro => "ro",
            Self::Rw => "rw",
            Self::Exec => "exec",
        }
    }
}

#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum NamespaceSensitivity {
    Public,
    Control,
    Privileged,
    Secret,
}

impl NamespaceSensitivity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Control => "control",
            Self::Privileged => "privileged",
            Self::Secret => "secret",
        }
    }
}

/// Typed value schema for capability properties, action parameters, and collection item members.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ValueType {
    Float {
        #[serde(deserialize_with = "crate::report::read_float")]
        min: f64,
        #[serde(deserialize_with = "crate::report::read_float")]
        max: f64,
    },
    Bool,
    String,
    Color,
    Path,
    DateTime,
    Host,
    Enum {
        values: Vec<String>,
    },
    Ref {
        collection: String,
    },
    MimeBlob,
    MimeList,
    Collection {
        record_type: String,
    },
    Stream {
        record_type: String,
    },
    Subtree,
    Action,
}

impl ValueType {
    /// Compact human-readable type label displayed in `s2 capability.inventory` and `s2 describe <ns>`.
    pub fn label(&self) -> String {
        match self {
            Self::Float { min, max } => format!("float({min}..{max})"),
            Self::Bool => "bool".into(),
            Self::String => "string".into(),
            Self::Color => "color(#rrggbb)".into(),
            Self::Path => "path".into(),
            Self::DateTime => "datetime".into(),
            Self::Host => "host".into(),
            Self::Enum { values } => format!("enum({})", values.join("|")),
            Self::Ref { collection } => format!("ref({collection})"),
            Self::MimeBlob => "mime_blob".into(),
            Self::MimeList => "mime_list".into(),
            Self::Collection { record_type } => format!("collection<{record_type}>"),
            Self::Stream { record_type } => format!("stream<{record_type}>"),
            Self::Subtree => "subtree".into(),
            Self::Action => "action".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamSpec {
    pub position: usize,
    pub name: String,
    pub value_type: ValueType,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default: Option<String>,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemPropertySpec {
    pub name: String,
    pub access: NamespaceAccess,
    pub value_type: ValueType,
    pub description: String,
}

/// Reconciled runtime availability state for a host capability namespace.
///
/// Distinguishes implementation support, backing hardware presence, interactive session
/// availability, and caller permission so `describe`, `capabilities`, `setup plan`,
/// and `MachineCard` agree on why a capability is usable or blocked.
#[derive(Queryable, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    #[default]
    Available,
    PermissionDenied,
    SessionUnavailable,
    HardwareAbsent,
    Unsupported,
}

impl CapabilityStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::PermissionDenied => "permission_denied",
            Self::SessionUnavailable => "session_unavailable",
            Self::HardwareAbsent => "hardware_absent",
            Self::Unsupported => "unsupported",
        }
    }
}

fn default_cap_true() -> bool {
    true
}

/// Structured availability breakdown reconciled against host hardware, desktop session,
/// capability policy, and `s2 setup plan` prerequisites (never auto-applying setup).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityAvailability {
    #[serde(default)]
    pub supported_verbs: Vec<crate::PolicyVerb>,
    #[serde(default)]
    pub permitted_verbs: Vec<crate::PolicyVerb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<crate::ObservationEvidence>,
    #[serde(default)]
    pub status: CapabilityStatus,
    #[serde(default = "default_cap_true")]
    pub implemented: bool,
    #[serde(default)]
    pub hardware_present: Option<bool>,
    #[serde(default)]
    pub session_available: Option<bool>,
    #[serde(default = "default_cap_true")]
    pub caller_permitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

impl Default for CapabilityAvailability {
    fn default() -> Self {
        Self::available()
    }
}

impl CapabilityAvailability {
    pub fn available() -> Self {
        Self {
            status: CapabilityStatus::Available,
            supported_verbs: Vec::new(),
            permitted_verbs: Vec::new(),
            evidence: None,
            implemented: true,
            hardware_present: None,
            session_available: None,
            caller_permitted: true,
            setup_item_id: None,
            unavailable_reason: None,
        }
    }

    /// Recomputes `status` from the four orthogonal capability axes in precedence order:
    /// `!implemented -> Unsupported`, `!hardware_present -> HardwareAbsent`,
    /// `!session_available -> SessionUnavailable`, `!caller_permitted -> PermissionDenied`,
    /// otherwise `Available`.
    pub fn recompute_status(&mut self) {
        self.status = if !self.implemented {
            CapabilityStatus::Unsupported
        } else if self.hardware_present == Some(false) {
            CapabilityStatus::HardwareAbsent
        } else if self.session_available == Some(false) {
            CapabilityStatus::SessionUnavailable
        } else if !self.caller_permitted {
            CapabilityStatus::PermissionDenied
        } else {
            CapabilityStatus::Available
        };
    }
}

/// Flat `LinqR`-queryable row representation of a [`NamespaceDescriptor`] backing `s2 capability.inventory`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceCapabilityRow {
    #[serde(default)]
    pub supported_verbs: String,
    #[serde(default)]
    pub permitted_verbs: String,
    #[serde(default)]
    pub has_gap: bool,
    #[serde(default)]
    pub gap: Option<String>,
    #[serde(default)]
    pub explanation: Option<String>,
    #[serde(default)]
    pub remediation: Option<String>,
    #[serde(default)]
    pub suggestion_ids: Option<String>,
    #[serde(default)]
    pub basis: Option<String>,
    #[serde(default)]
    pub confidence: Option<String>,
    #[serde(default)]
    pub evidence_source: Option<String>,
    #[serde(default)]
    pub observed_at_ms: Option<u64>,
    #[serde(default)]
    pub last_known: Option<String>,
    #[serde(default)]
    pub last_known_at_ms: Option<u64>,
    #[serde(default)]
    pub last_known_source: Option<String>,
    #[linqr(key)]
    pub namespace: String,
    pub monikers: String,
    pub kind: NamespaceKind,
    pub access: NamespaceAccess,
    pub sensitivity: NamespaceSensitivity,
    #[serde(default)]
    pub exposure: String,
    #[serde(default)]
    pub status: CapabilityStatus,
    #[serde(default = "default_cap_true")]
    pub implemented: bool,
    #[serde(default)]
    pub hardware_present: Option<bool>,
    #[serde(default)]
    pub session_available: Option<bool>,
    #[serde(default = "default_cap_true")]
    pub caller_permitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    pub value_type: String,
    pub backend: String,
    pub summary: String,
    pub elevation_required: bool,
    pub example: String,
}

/// Full cold descriptor for a host capability namespace node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamespaceDescriptor {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<crate::VerbDescriptor>,
    pub namespace: String,
    pub monikers: String,
    #[serde(rename = "node_kind")]
    pub kind: NamespaceKind,
    pub access: NamespaceAccess,
    pub sensitivity: NamespaceSensitivity,
    #[serde(default)]
    pub exposure: String,
    #[serde(flatten, default)]
    pub availability: CapabilityAvailability,
    pub value_type: String,
    pub backend: String,
    pub summary: String,
    pub elevation_required: bool,
    pub example: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub params: Vec<ParamSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub ops: Vec<crate::catalog::OperationDescriptor>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub item_properties: Vec<ItemPropertySpec>,
}

impl NamespaceDescriptor {
    /// Projects this descriptor into its flat `LinqR` [`NamespaceCapabilityRow`].
    pub fn to_capability_row(&self) -> NamespaceCapabilityRow {
        let evidence = self.availability.evidence.as_ref();
        let previous = evidence.and_then(|e| e.last_known.as_ref());
        let gap = evidence.and_then(|e| e.gap.as_deref());
        NamespaceCapabilityRow {
            supported_verbs: self
                .availability
                .supported_verbs
                .iter()
                .map(crate::PolicyVerb::as_str)
                .collect::<Vec<_>>()
                .join(","),
            permitted_verbs: self
                .availability
                .permitted_verbs
                .iter()
                .map(crate::PolicyVerb::as_str)
                .collect::<Vec<_>>()
                .join(","),
            has_gap: gap.is_some(),
            gap: gap.map(|g| g.code.clone()),
            explanation: gap.map(|g| g.explanation.clone()),
            remediation: gap.and_then(|g| g.remediation.clone()),
            suggestion_ids: None,
            basis: evidence.map(|e| e.basis.clone()),
            confidence: evidence.map(|e| e.confidence.clone()),
            evidence_source: evidence.map(|e| e.source.clone()),
            observed_at_ms: evidence.map(|e| e.observed_at_ms),
            last_known: previous.map(|e| e.state.clone()),
            last_known_at_ms: previous.map(|e| e.observed_at_ms),
            last_known_source: previous.map(|e| e.source.clone()),
            namespace: self.namespace.clone(),
            monikers: self.monikers.clone(),
            kind: self.kind,
            access: self.access,
            sensitivity: self.sensitivity,
            exposure: self.exposure.clone(),
            status: self.availability.status,
            implemented: self.availability.implemented,
            hardware_present: self.availability.hardware_present,
            session_available: self.availability.session_available,
            caller_permitted: self.availability.caller_permitted,
            setup_item_id: self.availability.setup_item_id.clone(),
            unavailable_reason: self.availability.unavailable_reason.clone(),
            value_type: self.value_type.clone(),
            backend: self.backend.clone(),
            summary: self.summary.clone(),
            elevation_required: self.elevation_required,
            example: self.example.clone(),
        }
    }
}

impl From<&NamespaceDescriptor> for NamespaceCapabilityRow {
    fn from(value: &NamespaceDescriptor) -> Self {
        value.to_capability_row()
    }
}

/// A subscription-local baseline or a change between two completed observations.
/// The key identifies the resource or keyed condition, never a device identifier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Queryable)]
pub struct CapabilityTransition {
    #[linqr(key)]
    pub id: String,
    pub ts_ms: u64,
    pub namespace: String,
    pub event: String,
    pub previous: Option<String>,
    pub current: String,
    pub previous_gap: Option<String>,
    pub previous_severity: Option<String>,
    pub previous_confidence: Option<String>,
    pub previous_source: Option<String>,
    pub previous_suggestion_ids: Option<String>,
    pub previous_hardware_present: Option<bool>,
    pub hardware_present: Option<bool>,
    pub previous_session_available: Option<bool>,
    pub session_available: Option<bool>,
    pub previous_setup_item_id: Option<String>,
    pub setup_item_id: Option<String>,
    pub gap: Option<String>,
    pub severity: Option<String>,
    pub confidence: String,
    pub source: String,
    pub explanation: String,
    pub remediation: Option<String>,
    pub suggestion_ids: Option<String>,
    pub resources: u64,
    pub conditions: u64,
    pub gaps: u64,
}

/// Unified OS system event record emitted on the multiplexed `system.events` stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Queryable)]
pub struct SystemEventRecord {
    #[linqr(key)]
    pub id: String,
    pub ts_ms: u64,
    pub category: String,
    pub event: String,
    pub target: String,
    pub detail: String,
    pub source: String,
}
