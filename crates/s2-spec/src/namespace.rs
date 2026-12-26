use linqr::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Authorized Tier-0 short monikers mapping to canonical `system.*` namespaces.
///
/// Includes Wave 1 (`audio`, `appearance`, `clock`/`time`, `clipboard`/`clip`) and
/// Wave 2 (`power`, `display`/`displays`/`screen`/`screens`, `network`/`net`, `notify`) so moniker
/// expansion is uniform from Day 1.
pub const TIER0_MONIKERS: &[(&str, &str)] = &[
    ("host", "system.host"),
    ("peer", "system.peer"),
    ("capability", "system.capability"),
    ("condition", "system.condition"),
    ("metric", "system.metric"),
    ("compute", "system.compute"),
    ("device", "system.device"),
    ("storage", "system.storage"),
    ("process", "system.process"),
    ("service", "system.service"),
    ("thermal", "system.thermal"),
    ("card", "system.host.card"),
    ("doctor", "system.host.audit"),
    ("cpu", "system.compute.cpu"),
    ("gpu", "system.compute.gpu"),
    ("memory", "system.compute.memory"),
    ("volume", "system.storage.volume"),
    ("socket", "system.network.socket"),
    ("playback", "system.audio.playback"),
    ("recording", "system.audio.recording"),
    ("battery", "system.power.battery"),
    ("audio", "system.audio"),
    ("appearance", "system.appearance"),
    ("clock", "system.clock"),
    ("time", "system.clock"),
    ("clipboard", "system.clipboard"),
    ("clip", "system.clipboard"),
    ("power", "system.power"),
    ("conditions", "system.conditions"),
    ("diagnostics", "system.diagnostics"),
    ("display", "system.display"),
    ("displays", "system.display"),
    ("screen", "system.display"),
    ("screens", "system.display"),
    ("network", "system.network"),
    ("net", "system.network"),
    ("notify", "system.notify"),
    ("events", "system.events"),
    ("event", "system.events"),
    ("console", "system.console"),
    ("tty", "system.console"),
    ("hostname", "system.host.name"),
    ("session", "system.session"),
    ("sessions", "system.session"),
    ("substrate", "system.substrate"),
    ("packages", "system.packages"),
    ("package", "system.package"),
    ("pkg", "system.packages"),
    ("update", "system.update"),
    ("updates", "system.update"),
];

/// Expands a Tier-0 moniker head token (e.g. `"audio"`, `"clip"`, `"time"`) into its
/// canonical `system.*` namespace prefix.
pub fn expand_namespace_moniker(head: &str) -> Option<&'static str> {
    let low = head.trim().to_ascii_lowercase();
    TIER0_MONIKERS
        .iter()
        .find(|(moniker, _)| *moniker == low)
        .map(|(_, canonical)| *canonical)
}

/// Returns `true` when `token` matches a registered Tier-0 namespace moniker.
pub fn is_namespace_moniker(token: &str) -> bool {
    expand_namespace_moniker(token).is_some()
}

/// Returns all authorized monikers registered for a canonical root namespace
/// (e.g. `"system.clock"` -> `&["clock", "time"]`).
pub fn monikers_for_namespace(canonical_root: &str) -> Vec<&'static str> {
    let low = canonical_root.trim().to_ascii_lowercase();
    TIER0_MONIKERS
        .iter()
        .filter(|(_, canonical)| *canonical == low)
        .map(|(moniker, _)| *moniker)
        .collect()
}

/// Parsed, normalized capability namespace path.
///
/// Dots separate namespace hierarchy (`system.audio.devices.playback`), while a slash
/// separates a collection instance key (`system.audio.devices.playback/stereo-mix.volume`).
/// Bracket sugar (`audio.devices.playback[stereo-mix].volume`) is accepted on input and
/// normalized into canonical slash form.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NamespacePath {
    pub canonical: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub collection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub item_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub member: Option<String>,
}

impl fmt::Display for NamespacePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical)
    }
}

fn is_valid_ns_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_valid_item_key(key: &str) -> bool {
    !key.is_empty()
        && !key.chars().any(char::is_whitespace)
        && !key.contains(['/', '[', ']', '\\'])
}

fn normalize_namespace_segments(raw_ns: &str) -> Result<String, String> {
    if raw_ns.is_empty() {
        return Err("empty namespace path".into());
    }
    if raw_ns.chars().any(char::is_whitespace) {
        return Err(format!(
            "namespace path `{raw_ns}` must not contain whitespace"
        ));
    }

    let raw_segments: Vec<&str> = raw_ns.split('.').collect();
    if raw_segments.iter().any(|s| !is_valid_ns_segment(s)) {
        return Err(format!(
            "invalid namespace path `{raw_ns}`: segments must be non-empty alphanumeric, `_`, or `-`"
        ));
    }

    let lowered: Vec<String> = raw_segments
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let expanded: String = if lowered[0] == "system" {
        if lowered.len() < 2 {
            return Err(
                "namespace path `system` must specify a subsystem (e.g. `system.audio`, `system.clock`)"
                    .into(),
            );
        }
        lowered.join(".")
    } else if let Some(prefix) = expand_namespace_moniker(&lowered[0]) {
        if lowered.len() == 1 {
            prefix.to_owned()
        } else {
            format!("{prefix}.{}", lowered[1..].join("."))
        }
    } else {
        return Err(format!(
            "unknown namespace root `{}` in `{raw_ns}` (expected `system.*` or a Tier-0 moniker: audio, appearance, clock/time, clipboard/clip, power, display/displays/screen/screens, console/tty, network/net, notify, events/event)",
            lowered[0]
        ));
    };

    // Map bare singular `system.audio.device` (when NOT followed by `.playback`/`.recording`)
    // to the `system.audio.devices` collection.
    if expanded == "system.audio.device" {
        Ok("system.audio.devices".to_owned())
    } else {
        Ok(expanded)
    }
}

impl NamespacePath {
    /// Parses a canonical `system.*` path, Tier-0 moniker path, slash-keyed instance path,
    /// or bracket-sugar instance path into a normalized [`NamespacePath`].
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("empty namespace path".into());
        }
        if trimmed.chars().any(char::is_whitespace) {
            return Err(format!(
                "namespace path `{trimmed}` must not contain whitespace"
            ));
        }

        let has_slash = trimmed.contains('/');
        let has_bracket = trimmed.contains('[') || trimmed.contains(']');
        if has_slash && has_bracket {
            return Err(format!(
                "invalid namespace path `{trimmed}`: do not mix `/` and `[...]` item selectors"
            ));
        }

        if has_bracket {
            let Some((lhs, after_open)) = trimmed.split_once('[') else {
                return Err(format!(
                    "invalid namespace path `{trimmed}`: unmatched `]`"
                ));
            };
            let Some((raw_key, after_close)) = after_open.split_once(']') else {
                return Err(format!(
                    "invalid namespace path `{trimmed}`: unclosed `[` selector"
                ));
            };
            if after_close.contains(['[', ']']) {
                return Err(format!(
                    "invalid namespace path `{trimmed}`: multiple `[...]` selectors are not supported"
                ));
            }
            if !is_valid_item_key(raw_key) {
                return Err(format!(
                    "invalid item key `{raw_key}` in `{trimmed}`"
                ));
            }

            let collection = normalize_namespace_segments(lhs)?;
            let item_key = raw_key.to_owned();
            let member = if after_close.is_empty() {
                None
            } else if let Some(rest) = after_close.strip_prefix('.') {
                let parts: Vec<&str> = rest.split('.').collect();
                if parts.iter().any(|p| !is_valid_ns_segment(p)) {
                    return Err(format!(
                        "invalid item member `{rest}` in `{trimmed}`"
                    ));
                }
                Some(rest.to_ascii_lowercase())
            } else {
                return Err(format!(
                    "invalid suffix `{after_close}` after `]` in `{trimmed}` (expected `.member`)"
                ));
            };

            let canonical = match &member {
                Some(m) if item_key.contains('.') => format!("{collection}[{item_key}].{m}"),
                None if item_key.contains('.') => format!("{collection}[{item_key}]"),
                Some(m) => format!("{collection}/{item_key}.{m}"),
                None => format!("{collection}/{item_key}"),
            };
            return Ok(Self {
                canonical,
                collection: Some(collection),
                item_key: Some(item_key),
                member,
            });
        }

        if has_slash {
            let (lhs, rhs) = trimmed
                .split_once('/')
                .ok_or_else(|| format!("invalid slash path `{trimmed}`"))?;
            if rhs.is_empty() || rhs.contains('/') {
                return Err(format!(
                    "invalid slash item selector in `{trimmed}`: expected `<collection>/<item_key>[.<member>]`"
                ));
            }

            let collection = normalize_namespace_segments(lhs)?;
            let (raw_key, member) = if let Some((k, rest)) = rhs.split_once('.') {
                let parts: Vec<&str> = rest.split('.').collect();
                if parts.iter().any(|p| !is_valid_ns_segment(p)) {
                    return Err(format!(
                        "invalid item member `{rest}` in `{trimmed}`"
                    ));
                }
                (k, Some(rest.to_ascii_lowercase()))
            } else {
                (rhs, None)
            };

            if !is_valid_item_key(raw_key) {
                return Err(format!(
                    "invalid item key `{raw_key}` in `{trimmed}`"
                ));
            }

            let item_key = raw_key.to_owned();
            let canonical = match &member {
                Some(m) if item_key.contains('.') => format!("{collection}[{item_key}].{m}"),
                None if item_key.contains('.') => format!("{collection}[{item_key}]"),
                Some(m) => format!("{collection}/{item_key}.{m}"),
                None => format!("{collection}/{item_key}"),
            };
            return Ok(Self {
                canonical,
                collection: Some(collection),
                item_key: Some(item_key),
                member,
            });
        }

        let mut canonical = normalize_namespace_segments(trimmed)?;
        // Map bare singular `display.monitor` / `system.display.monitor` (when NOT followed
        // by `/key` or `.member`) to the `system.display.monitors` collection.
        if canonical == "system.display.monitor" {
            canonical = "system.display.monitors".to_owned();
        }
        Ok(Self {
            canonical,
            collection: None,
            item_key: None,
            member: None,
        })
    }

    /// Returns the parent namespace prefix used for sibling capability hints.
    pub fn parent_prefix(&self) -> String {
        if let Some(ref col) = self.collection {
            return col.clone();
        }
        match self.canonical.rsplit_once('.') {
            Some((parent, _)) => parent.to_owned(),
            None => self.canonical.clone(),
        }
    }

    /// Returns the top-level `system.<subsystem>` prefix (e.g. `"system.audio"`).
    pub fn top_level_namespace(&self) -> Option<String> {
        let base = self.collection.as_deref().unwrap_or(&self.canonical);
        let mut parts = base.split('.');
        let root = parts.next()?;
        let sub = parts.next()?;
        Some(format!("{root}.{sub}"))
    }

    /// Returns `true` when this path targets a specific collection item (`/<key>` or `/<key>.<member>`).
    pub fn is_collection_item(&self) -> bool {
        self.item_key.is_some()
    }

    /// If this path targets display capture or preview (`system.display.capture`,
    /// `system.display.capture/<id>`, `system.display.preview`, `system.display.preview/<id>`,
    /// `system.display.monitors/<id>.capture`, or `system.display.monitors/<id>.preview`),
    /// returns `Some((monitor_key, is_preview))`.
    pub fn display_capture_target(&self) -> Option<(Option<&str>, bool)> {
        if self.item_key.is_none() {
            return match self.canonical.as_str() {
                "system.display.capture" => Some((None, false)),
                "system.display.preview" => Some((None, true)),
                _ => None,
            };
        }
        let col = self.collection.as_deref()?;
        let item_key = self.item_key.as_deref()?;
        match (col, self.member.as_deref()) {
            ("system.display.capture", None) => Some((Some(item_key), false)),
            ("system.display.preview", None) => Some((Some(item_key), true)),
            ("system.display.monitors" | "system.display", Some("capture")) => Some((Some(item_key), false)),
            ("system.display.monitors" | "system.display", Some("preview")) => Some((Some(item_key), true)),
            _ => None,
        }
    }
}

/// Normalizes shell-safe color tokens (`#ffffff`, `ffffff`, `fff`, `#fff`, or common CSS names)
/// into canonical lowercase `#rrggbb`.
pub fn normalize_color_token(raw: &str) -> Result<String, String> {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Err("empty color token (expected hex like `ffffff` or named color like `white`)".into());
    }

    let named = match norm.as_str() {
        "white" => Some("#ffffff"),
        "black" => Some("#000000"),
        "red" => Some("#ff0000"),
        "green" => Some("#008000"),
        "blue" => Some("#0000ff"),
        "copper" => Some("#b87333"),
        "slate" => Some("#708090"),
        "amber" => Some("#ffbf00"),
        "teal" => Some("#008080"),
        "gray" | "grey" => Some("#808080"),
        "cyan" => Some("#00ffff"),
        "magenta" => Some("#ff00ff"),
        "yellow" => Some("#ffff00"),
        "orange" => Some("#ffa500"),
        "purple" => Some("#800080"),
        "silver" => Some("#c0c0c0"),
        "navy" => Some("#000080"),
        _ => None,
    };
    if let Some(hex) = named {
        return Ok(hex.to_owned());
    }

    let hex = norm.strip_prefix('#').unwrap_or(&norm);
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let b = hex.as_bytes();
        let r = b[0] as char;
        let g = b[1] as char;
        let bl = b[2] as char;
        return Ok(format!("#{r}{r}{g}{g}{bl}{bl}"));
    }
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(format!("#{hex}"));
    }

    Err(format!(
        "invalid color `{raw}`: expected 6-digit hex (`ffffff` / `#ffffff`), 3-digit hex (`fff` / `#fff`), or a named color (white, black, red, green, blue, copper, slate, amber, teal, gray)"
    ))
}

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
    Float { min: f64, max: f64 },
    Bool,
    String,
    Color,
    Path,
    DateTime,
    Host,
    Enum { values: Vec<String> },
    Ref { collection: String },
    MimeBlob,
    MimeList,
    Collection { record_type: String },
    Stream { record_type: String },
    Subtree,
    Action,
}

impl ValueType {
    /// Compact human-readable type label displayed in `s2 capabilities` and `s2 describe <ns>`.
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
/// availability, and caller permission so `describe`, `capabilities`, `setup --check`,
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
/// capability policy, and `s2 setup --check` prerequisites (never auto-applying setup).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityAvailability {
    #[serde(default,skip_serializing_if="Option::is_none")]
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

/// Flat `LinqR`-queryable row representation of a [`NamespaceDescriptor`] backing `s2 capabilities`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceCapabilityRow {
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
    pub item_properties: Vec<ItemPropertySpec>,
}

impl NamespaceDescriptor {
    /// Projects this descriptor into its flat `LinqR` [`NamespaceCapabilityRow`].
    pub fn to_capability_row(&self) -> NamespaceCapabilityRow {
        let evidence=self.availability.evidence.as_ref();
        let previous=evidence.and_then(|e|e.last_known.as_ref());
        let gap = evidence.and_then(|e| e.gap.as_deref());
        NamespaceCapabilityRow {
            has_gap: gap.is_some(),
            gap: gap.map(|g| g.code.clone()),
            explanation: gap.map(|g| g.explanation.clone()),
            remediation: gap.and_then(|g| g.remediation.clone()),
            suggestion_ids: None,
            basis:evidence.map(|e|e.basis.clone()),
            confidence:evidence.map(|e|e.confidence.clone()),
            evidence_source:evidence.map(|e|e.source.clone()),
            observed_at_ms:evidence.map(|e|e.observed_at_ms),
            last_known:previous.map(|e|e.state.clone()),
            last_known_at_ms:previous.map(|e|e.observed_at_ms),
            last_known_source:previous.map(|e|e.source.clone()),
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

// ============================================================================
// Typed Collection Records: Audio & Clipboard MIME
// ============================================================================

#[derive(Queryable, Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[linqr(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum AudioDirection {
    Playback,
    Recording,
}

impl AudioDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Playback => "playback",
            Self::Recording => "recording",
        }
    }
}

fn default_audio_channels() -> u8 {
    2
}

fn default_audio_layout() -> String {
    "stereo".to_owned()
}

fn default_audio_sample_rate_hz() -> u32 {
    48_000
}

/// Typed audio endpoint record backing `system.audio.devices[.playback|.recording]`.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioDeviceRecord {
    pub id: String,
    pub native_id: String,
    pub name: String,
    pub direction: AudioDirection,
    pub is_default: bool,
    pub connected: bool,
    pub volume: f64,
    pub muted: bool,
    #[serde(default = "default_audio_channels")]
    pub channels: u8,
    #[serde(default = "default_audio_layout")]
    pub layout: String,
    #[serde(default = "default_audio_sample_rate_hz")]
    pub sample_rate_hz: u32,
}

const GENERIC_CHANNEL_LABELS: [&str; 32] = [
    "ch0", "ch1", "ch2", "ch3", "ch4", "ch5", "ch6", "ch7", "ch8", "ch9", "ch10", "ch11", "ch12",
    "ch13", "ch14", "ch15", "ch16", "ch17", "ch18", "ch19", "ch20", "ch21", "ch22", "ch23",
    "ch24", "ch25", "ch26", "ch27", "ch28", "ch29", "ch30", "ch31",
];

/// Requested channel mixing layout for `system.audio.spectrum` streams.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioChannelLayout {
    #[default]
    #[serde(rename = "mono")]
    Mono,
    #[serde(rename = "stereo")]
    Stereo,
    #[serde(rename = "quad")]
    Quad,
    #[serde(rename = "5.1")]
    Surround51,
    #[serde(rename = "7.1")]
    Surround71,
    #[serde(rename = "native")]
    Native,
}

impl AudioChannelLayout {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mono => "mono",
            Self::Stereo => "stereo",
            Self::Quad => "quad",
            Self::Surround51 => "5.1",
            Self::Surround71 => "7.1",
            Self::Native => "native",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mono" | "1.0" => Ok(Self::Mono),
            "stereo" | "2.0" => Ok(Self::Stereo),
            "quad" | "4.0" => Ok(Self::Quad),
            "5.1" | "surround51" | "5_1" => Ok(Self::Surround51),
            "7.1" | "surround71" | "7_1" => Ok(Self::Surround71),
            "native" => Ok(Self::Native),
            other => Err(format!(
                "invalid audio channel layout `{other}` (expected: mono | stereo | quad | 5.1 | 7.1 | native)"
            )),
        }
    }

    pub fn channel_count(self) -> Option<usize> {
        match self {
            Self::Mono => Some(1),
            Self::Stereo => Some(2),
            Self::Quad => Some(4),
            Self::Surround51 => Some(6),
            Self::Surround71 => Some(8),
            Self::Native => None,
        }
    }

    pub fn labels_for_count(n: usize) -> Vec<&'static str> {
        match n {
            0 => Vec::new(),
            1 => vec!["mono"],
            2 => vec!["left", "right"],
            4 => vec!["fl", "fr", "rl", "rr"],
            6 => vec!["fl", "fr", "fc", "lfe", "rl", "rr"],
            8 => vec!["fl", "fr", "fc", "lfe", "rl", "rr", "sl", "sr"],
            other => (0..other)
                .map(|i| GENERIC_CHANNEL_LABELS.get(i).copied().unwrap_or("ch"))
                .collect(),
        }
    }

    pub fn from_channel_count(n: u8) -> Self {
        match n {
            1 => Self::Mono,
            2 => Self::Stereo,
            4 => Self::Quad,
            6 => Self::Surround51,
            8 => Self::Surround71,
            _ => Self::Native,
        }
    }
}

impl fmt::Display for AudioChannelLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Per-subscriber FFT spectrum configuration (`layout` + quantized perceptual `bins`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpectrumOptions {
    #[serde(default)]
    pub layout: AudioChannelLayout,
    #[serde(default = "default_spectrum_bins")]
    pub bins: u8,
}

fn default_spectrum_bins() -> u8 {
    24
}

impl Default for SpectrumOptions {
    fn default() -> Self {
        Self {
            layout: AudioChannelLayout::Mono,
            bins: 24,
        }
    }
}

impl SpectrumOptions {
    /// Validates a requested FFT bin count (`3 | 8 | 16 | 24 | 32`).
    pub fn validate_bins(n: u8) -> Result<u8, String> {
        match n {
            3 | 8 | 16 | 24 | 32 => Ok(n),
            other => Err(format!(
                "unsupported spectrum bin count `{other}` (supported: 3, 8, 16, 24, 32)"
            )),
        }
    }
}

/// `LinqR`-queryable scalar projection of [`AudioSpectrumFrame`] used for `where` filtering.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSpectrumScalar {
    #[linqr(key)]
    pub device_id: String,
    pub ts_ms: u64,
    pub layout: String,
    pub bins: u8,
    pub rms: f64,
    pub peak: f64,
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    pub centroid_hz: u32,
    pub beat: bool,
}

/// Real-time FFT spectrum frame emitted on `system.audio.spectrum` reactive streams.
///
/// Scalar fields are filterable via `LinqR` (`AudioSpectrumFrame::schema()` / `to_scalar()`),
/// while `bands` and per-channel `channels` are always present in JSON and selectable via `select`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSpectrumFrame {
    pub device_id: String,
    pub ts_ms: u64,
    pub layout: String,
    pub bins: u8,
    pub bands: Vec<f64>,
    #[serde(default)]
    pub channels: BTreeMap<String, Vec<f64>>,
    pub rms: f64,
    pub peak: f64,
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    pub centroid_hz: u32,
    pub beat: bool,
}

impl AudioSpectrumFrame {
    /// Returns the `LinqR` entity schema for scalar spectrum predicates.
    pub fn schema() -> &'static linqr::entity::Schema {
        AudioSpectrumScalar::schema()
    }

    /// Projects this frame into its `LinqR`-queryable scalar row.
    pub fn to_scalar(&self) -> AudioSpectrumScalar {
        AudioSpectrumScalar {
            device_id: self.device_id.clone(),
            ts_ms: self.ts_ms,
            layout: self.layout.clone(),
            bins: self.bins,
            rms: self.rms,
            peak: self.peak,
            bass: self.bass,
            mid: self.mid,
            treble: self.treble,
            centroid_hz: self.centroid_hz,
            beat: self.beat,
        }
    }
}

/// Single available clipboard format entry backing `system.clipboard.mime`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardMimeEntry {
    #[linqr(key)]
    pub mime: String,
    pub kind: String,
    pub bytes: u64,
}

// ============================================================================
// Typed Display Models (`system.display.*`)
// ============================================================================

/// Output PNG color mode for `system.display.capture` and `system.display.preview`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayColorMode {
    #[default]
    Rgb,
    Gray,
}

impl DisplayColorMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Rgb => "rgb",
            Self::Gray => "gray",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rgb" | "color" => Ok(Self::Rgb),
            "gray" | "grey" | "grayscale" => Ok(Self::Gray),
            other => Err(format!(
                "invalid display color mode `{other}` (expected: rgb | gray)"
            )),
        }
    }
}

impl fmt::Display for DisplayColorMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Output compression strategy for `system.display.capture` and `system.display.preview`.
///
/// `Auto` defaults to lossless (OS lossless PNG -> pure-Rust fast deflate PNG), unless
/// `Lossy` or `as image/jpeg` is explicitly requested.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayCompression {
    #[default]
    Auto,
    Lossless,
    Lossy,
    None,
}

impl DisplayCompression {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Lossless => "lossless",
            Self::Lossy => "lossy",
            Self::None => "none",
        }
    }

    pub fn parse_str(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "lossless" | "png" => Ok(Self::Lossless),
            "lossy" | "jpeg" | "jpg" => Ok(Self::Lossy),
            "none" | "raw" => Ok(Self::None),
            other => Err(format!(
                "invalid display compression `{other}` (expected: auto | lossless | lossy | none)"
            )),
        }
    }
}

impl fmt::Display for DisplayCompression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Connected display monitor record backing `system.display.monitors`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Queryable)]
pub struct DisplayMonitorRecord {
    #[linqr(key)]
    pub id: String,
    pub native_id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub refresh_hz: u32,
    pub scale: f64,
    pub primary: bool,
}

/// Capture options (`width` + `mode` + `compression`) for `system.display.capture` / `preview`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayCaptureOptions {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub mode: DisplayColorMode,
    #[serde(default)]
    pub compression: DisplayCompression,
}

impl DisplayCaptureOptions {
    /// Compact 320px RGB thumbnail preset backing `system.display.preview`.
    pub fn preview() -> Self {
        Self {
            width: Some(320),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Auto,
        }
    }

    /// Default 256px RGB stream preset backing `watch screen.capture` / `watch display.capture`.
    pub fn stream_default() -> Self {
        Self {
            width: Some(256),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Auto,
        }
    }

    /// Validates a requested output width (`32..=3840`).
    pub fn validate_width(w: u32) -> Result<u32, String> {
        if (32..=3840).contains(&w) {
            Ok(w)
        } else {
            Err(format!(
                "display capture width `{w}` out of range (supported: 32..=3840)"
            ))
        }
    }
}

/// `LinqR`-queryable scalar projection of [`DisplayPreviewFrame`] used for `where` filtering.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Queryable)]
pub struct DisplayPreviewScalar {
    #[linqr(key)]
    pub monitor_id: String,
    pub ts_ms: u64,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub mode: String,
    pub mime: String,
    #[serde(default)]
    pub encoder: String,
    pub bytes: u64,
    pub motion: f64,
    pub changed_pct: f64,
    pub luma: f64,
    pub dominant_color: String,
}

/// Streamed display preview frame with screen physics (motion, luma, dominant color) and encoded image payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayPreviewFrame {
    pub monitor_id: String,
    pub ts_ms: u64,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub mode: String,
    pub mime: String,
    #[serde(default)]
    pub encoder: String,
    pub bytes: u64,
    pub motion: f64,
    pub changed_pct: f64,
    pub luma: f64,
    pub dominant_color: String,
    pub data_b64: String,
}

impl DisplayPreviewFrame {
    /// Returns the `LinqR` entity schema for scalar display preview predicates.
    pub fn schema() -> &'static linqr::entity::Schema {
        DisplayPreviewScalar::schema()
    }

    /// Projects this frame into its `LinqR`-queryable scalar row.
    pub fn to_scalar(&self) -> DisplayPreviewScalar {
        DisplayPreviewScalar {
            monitor_id: self.monitor_id.clone(),
            ts_ms: self.ts_ms,
            width: self.width,
            height: self.height,
            native_width: self.native_width,
            native_height: self.native_height,
            mode: self.mode.clone(),
            mime: self.mime.clone(),
            encoder: self.encoder.clone(),
            bytes: self.bytes,
            motion: self.motion,
            changed_pct: self.changed_pct,
            luma: self.luma,
            dominant_color: self.dominant_color.clone(),
        }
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

// ============================================================================
// Namespace Read Report & Mutation/Action Receipt
// ============================================================================

// Internally tagged enums may buffer arbitrary-precision JSON numbers as maps.
fn read_float<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    serde_json::Value::deserialize(d)?.as_f64().ok_or_else(|| serde::de::Error::custom("expected a number"))
}

/// Tagged value payload returned by `s2 get <ns>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NamespaceValue {
    Integer {
        value: u64,
    },
    Float {
        #[serde(deserialize_with = "read_float")]
        value: f64,
    },
    Bool {
        value: bool,
    },
    String {
        value: String,
    },
    Color {
        value: String,
    },
    Path {
        value: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        fit: Option<String>,
    },
    DateTime {
        value: String,
    },
    MimeList {
        entries: Vec<ClipboardMimeEntry>,
    },
    Blob {
        mime: String,
        bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        text: Option<String>,
        preview: String,
        #[serde(skip)]
        raw_bytes: Vec<u8>,
    },
    Subtree {
        entries: BTreeMap<String, serde_json::Value>,
    },
    ConsoleScreen(crate::console::ConsoleScreen),
    Null,
}

/// Structured report returned by reading a capability namespace node or collection item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamespaceReadReport {
    pub namespace: String,
    #[serde(rename = "node_kind")]
    pub kind: NamespaceKind,
    pub access: NamespaceAccess,
    pub sensitivity: NamespaceSensitivity,
    pub backend: String,
    pub value: NamespaceValue,
}

/// Transactional receipt returned by `s2 set <ns> ...` and `s2 run <ns> ...`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamespaceReceipt {
    pub namespace: String,
    pub verb: String,
    pub dry_run: bool,
    pub outcome: String,
    pub backend: String,
    pub elevation_required: bool,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub previous: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub current: Option<serde_json::Value>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub native_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub inspect_cmd: Option<String>,
}

// ============================================================================
// Canonical Wave-1 Capability Catalog Builder
// ============================================================================

/// Builds the canonical Wave-1 Tier-0 capability descriptors (`system.audio.*`,
/// `system.appearance.*`, `system.clock.*`, `system.clipboard.*`) using per-subsystem
/// backend labels supplied by the host adapter.
pub fn wave1_namespace_descriptors(
    audio_backend: &str,
    appearance_backend: &str,
    clock_backend: &str,
    clipboard_backend: &str,
) -> Vec<NamespaceDescriptor> {
    let audio_item_props = vec![
        ItemPropertySpec {
            name: "volume".into(),
            access: NamespaceAccess::Rw,
            value_type: ValueType::Float { min: 0.0, max: 1.0 },
            description: "Per-device endpoint scalar volume (0.0..=1.0)".into(),
        },
        ItemPropertySpec {
            name: "muted".into(),
            access: NamespaceAccess::Rw,
            value_type: ValueType::Bool,
            description: "Per-device endpoint mute state".into(),
        },
    ];

    let fit_enum = ValueType::Enum {
        values: vec![
            "cover".into(),
            "contain".into(),
            "fill".into(),
            "tile".into(),
            "center".into(),
            "span".into(),
        ],
    };

    vec![
        // ---- system.audio ----
        NamespaceDescriptor {
            namespace: "system.audio".into(),
            monikers: "audio".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Subtree.label(),
            backend: audio_backend.into(),
            summary: "Default audio volume, mute state, and playback/recording device endpoints.".into(),
            elevation_required: false,
            example: "s2 audio".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.audio.volume".into(),
            monikers: "audio.volume".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Float { min: 0.0, max: 1.0 }.label(),
            backend: audio_backend.into(),
            summary: "Master volume level of the default playback endpoint (0.0..=1.0).".into(),
            elevation_required: false,
            example: "s2 set audio.volume 0.5".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "level".into(),
                value_type: ValueType::Float { min: 0.0, max: 1.0 },
                required: true,
                default: None,
                description: "Normalized volume level between 0.0 and 1.0".into(),
            }],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.audio.muted".into(),
            monikers: "audio.muted".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Bool.label(),
            backend: audio_backend.into(),
            summary: "Mute state of the default playback endpoint.".into(),
            elevation_required: false,
            example: "s2 set audio.muted true".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "muted".into(),
                value_type: ValueType::Bool,
                required: true,
                default: None,
                description: "Boolean mute flag (true | false)".into(),
            }],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.audio.devices".into(),
            monikers: "audio.devices,audio.device".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection {
                record_type: "AudioDeviceRecord".into(),
            }
            .label(),
            backend: audio_backend.into(),
            summary: "All playback and recording audio endpoints queryable via Shell-Native LINQ.".into(),
            elevation_required: false,
            example: "s2 audio.devices select id,name,direction,is_default".into(),
            params: Vec::new(),
            item_properties: audio_item_props.clone(),
        },
        NamespaceDescriptor {
            namespace: "system.audio.devices.playback".into(),
            monikers: "audio.devices.playback".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection {
                record_type: "AudioDeviceRecord".into(),
            }
            .label(),
            backend: audio_backend.into(),
            summary: "Playback audio endpoints with slash-keyed `.volume` and `.muted` item control.".into(),
            elevation_required: false,
            example: "s2 set audio.devices.playback/stereo-mix.volume 0.5".into(),
            params: Vec::new(),
            item_properties: audio_item_props.clone(),
        },
        NamespaceDescriptor {
            namespace: "system.audio.devices.recording".into(),
            monikers: "audio.devices.recording".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection {
                record_type: "AudioDeviceRecord".into(),
            }
            .label(),
            backend: audio_backend.into(),
            summary: "Recording (microphone/input) audio endpoints with slash-keyed `.volume` and `.muted` item control.".into(),
            elevation_required: false,
            example: "s2 audio.devices.recording where connected".into(),
            params: Vec::new(),
            item_properties: audio_item_props,
        },
        NamespaceDescriptor {
            namespace: "system.audio.device.playback".into(),
            monikers: "audio.device.playback".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Ref {
                collection: "system.audio.devices.playback".into(),
            }
            .label(),
            backend: audio_backend.into(),
            summary: "Active default playback device ID referencing `system.audio.devices.playback`.".into(),
            elevation_required: false,
            example: "s2 set audio.device.playback speakers-realtek".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "device_id".into(),
                value_type: ValueType::Ref {
                    collection: "system.audio.devices.playback".into(),
                },
                required: true,
                default: None,
                description: "Playback device ID from `system.audio.devices.playback`".into(),
            }],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.audio.device.recording".into(),
            monikers: "audio.device.recording".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Ref {
                collection: "system.audio.devices.recording".into(),
            }
            .label(),
            backend: audio_backend.into(),
            summary: "Active default recording device ID referencing `system.audio.devices.recording`.".into(),
            elevation_required: false,
            example: "s2 set audio.device.recording usb-mic-shure".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "device_id".into(),
                value_type: ValueType::Ref {
                    collection: "system.audio.devices.recording".into(),
                },
                required: true,
                default: None,
                description: "Recording device ID from `system.audio.devices.recording`".into(),
            }],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.audio.spectrum".into(),
            monikers: "audio.spectrum".into(),
            kind: NamespaceKind::Stream,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Stream {
                record_type: "AudioSpectrumFrame".into(),
            }
            .label(),
            backend: audio_backend.into(),
            summary: "Real-time FFT audio spectrum bands, RMS/peak energy, frequency centroid, and beat onset stream.".into(),
            elevation_required: false,
            example: "s2 watch audio.spectrum bins=24 layout=mono every 33ms".into(),
            params: vec![
                ParamSpec {
                    position: 0,
                    name: "bins".into(),
                    value_type: ValueType::Enum {
                        values: vec![
                            "3".into(),
                            "8".into(),
                            "16".into(),
                            "24".into(),
                            "32".into(),
                        ],
                    },
                    required: false,
                    default: Some("24".into()),
                    description: "Log-spaced perceptual FFT frequency bin count (3 | 8 | 16 | 24 | 32)".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "layout".into(),
                    value_type: ValueType::Enum {
                        values: vec![
                            "mono".into(),
                            "stereo".into(),
                            "quad".into(),
                            "5.1".into(),
                            "7.1".into(),
                            "native".into(),
                        ],
                    },
                    required: false,
                    default: Some("mono".into()),
                    description: "Channel mixing layout (mono | stereo | quad | 5.1 | 7.1 | native)".into(),
                },
            ],
            item_properties: Vec::new(),
        },
        // ---- system.appearance ----
        NamespaceDescriptor {
            namespace: "system.appearance".into(),
            monikers: "appearance".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Subtree.label(),
            backend: appearance_backend.into(),
            summary: "Desktop color theme, wallpaper image, background color, and foreground/accent color.".into(),
            elevation_required: false,
            example: "s2 appearance".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.appearance.theme".into(),
            monikers: "appearance.theme".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Enum {
                values: vec!["dark".into(), "light".into()],
            }
            .label(),
            backend: appearance_backend.into(),
            summary: "Desktop UI color scheme preference (`dark` | `light`).".into(),
            elevation_required: false,
            example: "s2 set appearance.theme dark".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "theme".into(),
                value_type: ValueType::Enum {
                    values: vec!["dark".into(), "light".into()],
                },
                required: true,
                default: None,
                description: "Preferred color theme (`dark` | `light`)".into(),
            }],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.appearance.background.image".into(),
            monikers: "appearance.background.image".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Path.label(),
            backend: appearance_backend.into(),
            summary: "Desktop wallpaper image path with optional fit mode (default: `cover`).".into(),
            elevation_required: false,
            example: "s2 set appearance.background.image wallpaper.jpg cover".into(),
            params: vec![
                ParamSpec {
                    position: 0,
                    name: "path".into(),
                    value_type: ValueType::Path,
                    required: true,
                    default: None,
                    description: "Filesystem path to the wallpaper image".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "fit".into(),
                    value_type: fit_enum,
                    required: false,
                    default: Some("cover".into()),
                    description: "Scaling fit mode (`cover` | `contain` | `fill` | `tile` | `center` | `span`)".into(),
                },
            ],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.appearance.background.color".into(),
            monikers: "appearance.background.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Color.label(),
            backend: appearance_backend.into(),
            summary: "Desktop solid background color (shell-safe hex or CSS name normalized to `#rrggbb`).".into(),
            elevation_required: false,
            example: "s2 set appearance.background.color 1e1e2e".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "color".into(),
                value_type: ValueType::Color,
                required: true,
                default: None,
                description: "Hex (`ffffff`, `#fff`) or CSS color name (`slate`, `black`)".into(),
            }],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.appearance.foreground.color".into(),
            monikers: "appearance.foreground.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Color.label(),
            backend: appearance_backend.into(),
            summary: "Desktop foreground/accent color (shell-safe hex or CSS name normalized to `#rrggbb`).".into(),
            elevation_required: false,
            example: "s2 set appearance.foreground.color ffffff".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "color".into(),
                value_type: ValueType::Color,
                required: true,
                default: None,
                description: "Hex (`ffffff`, `#fff`) or CSS color name (`white`, `copper`)".into(),
            }],
            item_properties: Vec::new(),
        },
        // ---- system.clock ----
        NamespaceDescriptor {
            namespace: "system.clock".into(),
            monikers: "clock,time".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Subtree.label(),
            backend: clock_backend.into(),
            summary: "Host UTC/local timestamps, timezone, and NTP synchronization status.".into(),
            elevation_required: false,
            example: "s2 clock".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clock.utc".into(),
            monikers: "clock.utc,time.utc".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::DateTime.label(),
            backend: clock_backend.into(),
            summary: "Current host wall-clock time in ISO-8601 UTC.".into(),
            elevation_required: false,
            example: "s2 clock.utc".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clock.local".into(),
            monikers: "clock.local,time.local".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::DateTime.label(),
            backend: clock_backend.into(),
            summary: "Current host local wall-clock time with timezone offset.".into(),
            elevation_required: false,
            example: "s2 clock.local".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clock.timezone".into(),
            monikers: "clock.timezone,time.timezone".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Privileged,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::String.label(),
            backend: clock_backend.into(),
            summary: "Configured host timezone identifier (IANA or OS timezone name).".into(),
            elevation_required: true,
            example: "s2 set clock.timezone UTC --dry-run".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "timezone".into(),
                value_type: ValueType::String,
                required: true,
                default: None,
                description: "Target timezone identifier (e.g. `UTC`, `America/New_York`)".into(),
            }],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clock.ntp.synced".into(),
            monikers: "clock.ntp.synced,time.ntp.synced".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Bool.label(),
            backend: clock_backend.into(),
            summary: "Whether the host clock is currently synchronized with an NTP source.".into(),
            elevation_required: false,
            example: "s2 clock.ntp.synced".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clock.ntp.server".into(),
            monikers: "clock.ntp.server,time.ntp.server".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::String.label(),
            backend: clock_backend.into(),
            summary: "Configured or active upstream NTP peer server.".into(),
            elevation_required: false,
            example: "s2 clock.ntp.server".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clock.sync".into(),
            monikers: "clock.sync,time.sync".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Privileged,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Action.label(),
            backend: clock_backend.into(),
            summary: "Trigger an immediate NTP clock resynchronization (optionally against a specific server).".into(),
            elevation_required: true,
            example: "s2 run clock.sync ntp.service.org --dry-run".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "server".into(),
                value_type: ValueType::Host,
                required: false,
                default: None,
                description: "Optional NTP server hostname or IP address".into(),
            }],
            item_properties: Vec::new(),
        },
        // ---- system.clipboard ----
        NamespaceDescriptor {
            namespace: "system.clipboard".into(),
            monikers: "clipboard,clip".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Secret,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::MimeBlob.label(),
            backend: clipboard_backend.into(),
            summary: "MIME-agnostic host clipboard payload (text, HTML, PNG/images, files, or binary blobs).".into(),
            elevation_required: false,
            example: "s2 get clipboard".into(),
            params: vec![
                ParamSpec {
                    position: 0,
                    name: "value_or_path".into(),
                    value_type: ValueType::MimeBlob,
                    required: false,
                    default: None,
                    description: "Inline value, file path, or streamed blob payload".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "mime".into(),
                    value_type: ValueType::String,
                    required: false,
                    default: Some("text/plain;charset=utf-8".into()),
                    description: "Explicit MIME media type override (e.g. `text/plain`, `image/png`)".into(),
                },
            ],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clipboard.mime".into(),
            monikers: "clipboard.mime,clip.mime".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::MimeList.label(),
            backend: clipboard_backend.into(),
            summary: "Available MIME formats currently offered by the host clipboard.".into(),
            elevation_required: false,
            example: "s2 clipboard.mime".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.clipboard.clear".into(),
            monikers: "clipboard.clear,clip.clear".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Secret,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Action.label(),
            backend: clipboard_backend.into(),
            summary: "Clear all formats currently stored on the host clipboard.".into(),
            elevation_required: false,
            example: "s2 run clipboard.clear".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
    ]
}

/// Builds the canonical `system.display.*` capability descriptors (`system.display`,
/// `system.display.monitors`, `system.display.capture`, `system.display.preview`).
///
/// Adapters should append these descriptors only when at least one display is present;
/// headless hosts omit them cleanly.
pub fn display_namespace_descriptors(backend: &str) -> Vec<NamespaceDescriptor> {
    let monitor_item_props = vec![
        ItemPropertySpec {
            name: "capture".into(),
            access: NamespaceAccess::Ro,
            value_type: ValueType::MimeBlob,
            description: "Capture an image of this monitor (optional width=32..=3840, mode=rgb|gray, compression=auto|lossless|lossy|none)".into(),
        },
        ItemPropertySpec {
            name: "preview".into(),
            access: NamespaceAccess::Ro,
            value_type: ValueType::MimeBlob,
            description: "Capture a 320px RGB thumbnail preview of this monitor".into(),
        },
    ];

    vec![
        NamespaceDescriptor {
            namespace: "system.display".into(),
            monikers: "display,displays,screen,screens".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Subtree.label(),
            backend: backend.into(),
            summary: "Connected display monitors, screen capture, and thumbnail preview telemetry.".into(),
            elevation_required: false,
            example: "s2 display".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.display.monitors".into(),
            monikers: "display.monitors,displays.monitors,screen.monitors,screens.monitors,display.monitor,screen.monitor".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection {
                record_type: "DisplayMonitorRecord".into(),
            }
            .label(),
            backend: backend.into(),
            summary: "Connected display monitors with resolution, position, refresh rate, DPI scale, and per-monitor capture.".into(),
            elevation_required: false,
            example: "s2 display.monitors select id,name,width,height,refresh_hz,primary".into(),
            params: Vec::new(),
            item_properties: monitor_item_props,
        },
        NamespaceDescriptor {
            namespace: "system.display.capture".into(),
            monikers: "display.capture,displays.capture,screen.capture,screens.capture".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::MimeBlob.label(),
            backend: backend.into(),
            summary: "Capture an image of the primary display or a keyed monitor (`screen.capture/<id>`) — or stream frames with motion/luma physics via watch.".into(),
            elevation_required: false,
            example: "s2 get screen.capture width=640 mode=rgb --out shot.png".into(),
            params: vec![
                ParamSpec {
                    position: 0,
                    name: "width".into(),
                    value_type: ValueType::Float {
                        min: 32.0,
                        max: 3840.0,
                    },
                    required: false,
                    default: None,
                    description: "Optional u32 target width in pixels (32..=3840; aspect-ratio height auto-calculated)".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "mode".into(),
                    value_type: ValueType::Enum {
                        values: vec!["rgb".into(), "gray".into()],
                    },
                    required: false,
                    default: Some("rgb".into()),
                    description: "Output PNG color mode (rgb | gray, default rgb)".into(),
                },
            ],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.display.preview".into(),
            monikers: "display.preview,displays.preview,screen.preview,screens.preview".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::MimeBlob.label(),
            backend: backend.into(),
            summary: "Color thumbnail alias for system.display.capture width=320 mode=rgb.".into(),
            elevation_required: false,
            example: "s2 get screen.preview --out preview.png".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "mode".into(),
                value_type: ValueType::Enum {
                    values: vec!["rgb".into(), "gray".into()],
                },
                required: false,
                default: Some("rgb".into()),
                description: "Output PNG color mode (rgb | gray, default rgb)".into(),
            }],
            item_properties: Vec::new(),
        },
    ]
}

/// Validates a host name against strict RFC-1123 DNS label rules (`1..=63` ASCII `[A-Za-z0-9-]`,
/// no leading or trailing `-`, no dots, whitespace, or shell metacharacters).
pub fn validate_hostname(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("hostname cannot be empty (expected an RFC-1123 label like `node-01`)".into());
    }
    if trimmed.len() > 63 {
        return Err(format!(
            "hostname `{trimmed}` exceeds 63-character RFC-1123 label limit ({} chars)",
            trimmed.len()
        ));
    }
    if trimmed.starts_with('-') || trimmed.ends_with('-') {
        return Err(format!(
            "invalid hostname `{trimmed}`: must not start or end with `-`"
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(format!(
            "invalid hostname `{trimmed}`: only ASCII letters, digits, and `-` are permitted (no dots, spaces, or shell metacharacters)"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Builds the canonical `system.name` (host name) Tier-0 capability descriptor.
pub fn system_name_descriptor(backend: &str) -> NamespaceDescriptor {
    NamespaceDescriptor {
        namespace: "system.name".into(),
        monikers: "hostname".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Privileged,
        exposure: String::new(),
        availability: CapabilityAvailability::available(),
        value_type: ValueType::Host.label(),
        backend: backend.into(),
        summary: "Host machine name (RFC-1123 label); `get system.name` reads current hostname, `set system.name <name>` updates OS hostname with `--dry-run` planning.".into(),
        elevation_required: true,
        example: "s2 set system.name node-01 --dry-run".into(),
        params: vec![ParamSpec {
            position: 0,
            name: "hostname".into(),
            value_type: ValueType::Host,
            required: true,
            default: None,
            description: "RFC-1123 hostname label (1..=63 ASCII letters, digits, and hyphens)".into(),
        }],
        item_properties: Vec::new(),
    }
}

/// Builds the `system.display.virtual` descriptor representing demand-activated headless
/// virtual display capability (0% idle load; Local-only by default).
pub fn virtual_display_descriptor(
    backend: &str,
    implemented: bool,
    available: bool,
    setup_item_id: Option<&str>,
    unavailable_reason: Option<&str>,
) -> NamespaceDescriptor {
    let mut availability = CapabilityAvailability::available();
    availability.implemented = implemented;
    if !available {
        availability.session_available = Some(false);
        availability.setup_item_id = setup_item_id.map(ToOwned::to_owned);
        availability.unavailable_reason = unavailable_reason.map(ToOwned::to_owned);
    }
    availability.recompute_status();
    NamespaceDescriptor {
        namespace: "system.display.virtual".into(),
        monikers: "display.virtual,screen.virtual".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        exposure: String::new(),
        availability,
        value_type: "virtual_display_status".into(),
        backend: backend.into(),
        summary: "Demand-activated headless graphical virtual display status and backend readiness (0% idle load; local-only by default).".into(),
        elevation_required: false,
        example: "s2 get display.virtual".into(),
        params: Vec::new(),
        item_properties: Vec::new(),
    }
}

/// Builds the canonical `system.console` and `system.console.vts` capability descriptors.
///
/// Reflects honest runtime readability (`readable`: true when the caller can read `/dev/vcsa*`,
/// false when `PermissionDenied` due to missing `tty` group membership, linking `setup_item_id`).
pub fn console_descriptors(
    backend: &str,
    readable: bool,
    setup_item_id: Option<&str>,
    unavailable_reason: Option<&str>,
) -> Vec<NamespaceDescriptor> {
    let mut screen_avail = CapabilityAvailability::available();
    if !readable {
        screen_avail.caller_permitted = false;
        screen_avail.setup_item_id = setup_item_id.map(ToOwned::to_owned);
        screen_avail.unavailable_reason = unavailable_reason.map(ToOwned::to_owned);
        screen_avail.recompute_status();
    }

    vec![
        NamespaceDescriptor {
            namespace: "system.console".into(),
            monikers: "console,tty".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            exposure: String::new(),
            availability: screen_avail,
            value_type: "console_screen".into(),
            backend: backend.into(),
            summary: "Live text-mode virtual console screen buffer (Unicode + 16-color ANSI + cursor; supports `console/tty1`, `as text/plain`, `as text/x-ansi`, `as image/png`, and `watch console`).".into(),
            elevation_required: false,
            example: "s2 console".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.console.vts".into(),
            monikers: "console.vts,tty.vts".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection {
                record_type: "ConsoleVtRecord".into(),
            }
            .label(),
            backend: backend.into(),
            summary: "Discovered kernel virtual consoles (`tty1..ttyN`) with active VT indicator, dimensions, Unicode support, and readability.".into(),
            elevation_required: false,
            example: "s2 console.vts where active=true".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
    ]
}

/// Builds the canonical `system.events` capability descriptor (streamable, read-only).
pub fn system_events_descriptor(backend: &str) -> NamespaceDescriptor {
    NamespaceDescriptor {
        namespace: "system.events".into(),
        monikers: "events,event".into(),
        kind: NamespaceKind::Stream,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Public,
        exposure: String::new(),
        availability: CapabilityAvailability::available(),
        value_type: ValueType::Stream {
            record_type: "SystemEventRecord".into(),
        }
        .label(),
        backend: backend.into(),
        summary: "Unified multiplexed OS system event stream (audio.device, display.monitor, appearance, service, device, socket).".into(),
        elevation_required: false,
        example: "s2 watch events where category=audio.device and (event=connect or event=disconnect)".into(),
        params: Vec::new(),
        item_properties: Vec::new(),
    }
}

/// Builds the canonical `system.power.*` capability descriptors (power status, reboot-required,
/// WoL NIC inventory, reboot/shutdown/suspend/cancel, and Wake-on-LAN).
pub fn power_namespace_descriptors(
    backend: &str,
    supports_suspend: bool,
) -> Vec<NamespaceDescriptor> {
    let delay_param = ParamSpec {
        position: 0,
        name: "delay".into(),
        value_type: ValueType::String,
        required: false,
        default: Some("2s".into()),
        description: "Optional handoff delay before execution (default 2s; e.g. `delay=15s`, `delay=5m`).".into(),
    };
    let wake_param = ParamSpec {
        position: 0,
        name: "target".into(),
        value_type: ValueType::String,
        required: true,
        default: None,
        description: "Target MAC address (`aa:bb:cc:dd:ee:ff`) or cached fleet hostname.".into(),
    };

    let mut out = vec![
        NamespaceDescriptor {
            namespace: "system.power".into(),
            monikers: "power".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "object".into(),
            backend: backend.into(),
            summary: "Host power readiness, reboot-required diagnostics, Wake-on-LAN NIC inventory, and pending power actions.".into(),
            elevation_required: false,
            example: "s2 get power".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.telemetry".into(),
            monikers: "power.telemetry".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "PowerTelemetry".into() }.label(),
            backend: backend.into(),
            summary: "Current power source, plan, battery estimates and sleep availability.".into(),
            elevation_required: false,
            example: "s2 power.telemetry".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.conditions".into(),
            monikers: "conditions".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "Condition".into() }.label(),
            backend: backend.into(),
            summary: "Current system conditions, severity, confidence, evidence and limits.".into(),
            elevation_required: false,
            example: "s2 conditions where severity=warning".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.coverage".into(),
            monikers: "power.coverage".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "PowerCoverage".into() }.label(),
            backend: backend.into(),
            summary: "Per-OS power and thermal capabilities with evidence, gaps and applicability.".into(),
            elevation_required: false,
            example: "s2 power.coverage".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.thermal".into(),
            monikers: "power.thermal".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "ThermalReading".into() }.label(),
            backend: backend.into(),
            summary: "On-demand CPU, GPU and firmware temperatures, device limits and current thermal pressure.".into(),
            elevation_required: false,
            example: "s2 power.thermal".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.batteries".into(),
            monikers: "power.batteries".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "BatteryReading".into() }.label(),
            backend: backend.into(),
            summary: "Anonymous battery capacity, health, charge, draw and runtime where reported.".into(),
            elevation_required: false,
            example: "s2 power.batteries".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.diagnostics".into(),
            monikers: "diagnostics".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "DiagnosticReading".into() }.label(),
            backend: backend.into(),
            summary: "On-demand sensor readings, drive health, energy counters and video profiles.".into(),
            elevation_required: false,
            example: "s2 diagnostics".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.inhibitors".into(),
            monikers: "power.inhibitors".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "PowerInhibitor".into() }.label(),
            backend: backend.into(),
            summary: "Active sleep, idle and shutdown requests, grouped by effect and holder class.".into(),
            elevation_required: false,
            example: "s2 power.inhibitors".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.readiness".into(),
            monikers: "power.readiness".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "PowerReadiness".into() }.label(),
            backend: backend.into(),
            summary: "Sleep, Wake-on-LAN and workload guidance from available power evidence.".into(),
            elevation_required: false,
            example: "s2 power.readiness".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.history".into(),
            monikers: "power.history".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "PowerEvent".into() }.label(),
            backend: backend.into(),
            summary: "Recent boot and shutdown evidence, newest records first.".into(),
            elevation_required: false,
            example: "s2 power.history".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.reboot_required".into(),
            monikers: "power.reboot_required".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "object".into(),
            backend: backend.into(),
            summary: "Indicates whether the OS has a pending reboot (kernel update, Windows Update, or staged host rename) with concrete reasons.".into(),
            elevation_required: false,
            example: "s2 get power.reboot_required".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.wol".into(),
            monikers: "power.wol".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "array".into(),
            backend: backend.into(),
            summary: "Physical network interfaces with MAC address, subnet broadcast, and Wake-on-LAN readiness.".into(),
            elevation_required: false,
            example: "s2 get power.wol".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.reboot".into(),
            monikers: "power.reboot".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Reboot the host cleanly with a receipt-safe default 2s delay (cancelable via `power.cancel`).".into(),
            elevation_required: true,
            example: "s2 run power.reboot delay=5s --dry-run".into(),
            params: vec![delay_param.clone()],
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.power.shutdown".into(),
            monikers: "power.shutdown".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Power off the host cleanly with a receipt-safe default 2s delay (cancelable via `power.cancel`).".into(),
            elevation_required: true,
            example: "s2 run power.shutdown delay=5s --dry-run".into(),
            params: vec![delay_param],
            item_properties: Vec::new(),
        },
    ];

    if supports_suspend {
        out.push(NamespaceDescriptor {
            namespace: "system.power.suspend".into(),
            monikers: "power.suspend".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Suspend the host to RAM (S3/s2idle sleep).".into(),
            elevation_required: false,
            example: "s2 run power.suspend --dry-run".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        });
    }

    out.push(NamespaceDescriptor {
        namespace: "system.power.cancel".into(),
        monikers: "power.cancel".into(),
        kind: NamespaceKind::Action,
        access: NamespaceAccess::Exec,
        sensitivity: NamespaceSensitivity::Public,
        exposure: String::new(),
        availability: CapabilityAvailability::available(),
        value_type: "receipt".into(),
        backend: backend.into(),
        summary: "Cancel a pending delayed reboot or shutdown.".into(),
        elevation_required: true,
        example: "s2 run power.cancel --dry-run".into(),
        params: Vec::new(),
        item_properties: Vec::new(),
    });

    out.push(NamespaceDescriptor {
        namespace: "system.power.wake".into(),
        monikers: "power.wake".into(),
        kind: NamespaceKind::Action,
        access: NamespaceAccess::Exec,
        sensitivity: NamespaceSensitivity::Public,
        exposure: String::new(),
        availability: CapabilityAvailability::available(),
        value_type: "receipt".into(),
        backend: "s2/wol-udp".into(),
        summary: "Send an L2 Wake-on-LAN magic packet to a MAC address or cached fleet hostname.".into(),
        elevation_required: false,
        example: "s2 run power.wake test-popos --dry-run".into(),
        params: vec![wake_param],
        item_properties: Vec::new(),
    });

    out
}

/// Builds the canonical `system.session.*` capability descriptors (`session.uptime` and optional `session.lock`).
pub fn session_namespace_descriptors(
    backend: &str,
    lock_supported: bool,
) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        NamespaceDescriptor {
            namespace: "system.session".into(),
            monikers: "session,sessions".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "object".into(),
            backend: backend.into(),
            summary: "Active interactive login sessions and session uptime (distinct from kernel `system.uptime`).".into(),
            elevation_required: false,
            example: "s2 get session".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.session.uptime".into(),
            monikers: "session.uptime".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "object".into(),
            backend: backend.into(),
            summary: "Primary active user session uptime, login user, and lock status (null when no session is logged in).".into(),
            elevation_required: false,
            example: "s2 get session.uptime".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
    ];

    if lock_supported {
        out.push(NamespaceDescriptor {
            namespace: "system.session.lock".into(),
            monikers: "session.lock".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Lock the active graphical workstation session.".into(),
            elevation_required: false,
            example: "s2 run session.lock --dry-run".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        });
    }

    out
}

/// Builds the canonical `system.substrate.*` capability descriptors (S² daemon metadata, uptime, and supervisor restart).
pub fn substrate_namespace_descriptors(
    backend: &str,
    restart_supported: bool,
) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        NamespaceDescriptor {
            namespace: "system.substrate".into(),
            monikers: "substrate".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "object".into(),
            backend: backend.into(),
            summary: "S² daemon runtime metadata (version, uptime, PID, init supervisor, binary path, elevation).".into(),
            elevation_required: false,
            example: "s2 get substrate".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.substrate.uptime".into(),
            monikers: "substrate.uptime".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "object".into(),
            backend: backend.into(),
            summary: "Elapsed uptime of the running S² substrate daemon process.".into(),
            elevation_required: false,
            example: "s2 get substrate.uptime".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
    ];

    if restart_supported {
        out.push(NamespaceDescriptor {
            namespace: "system.substrate.restart".into(),
            monikers: "substrate.restart".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Restart the S² substrate daemon cleanly via its native OS supervisor after flushing the receipt.".into(),
            elevation_required: true,
            example: "s2 run substrate.restart --dry-run".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        });
    }

    out
}

/// Builds the canonical `system.packages.*` capability descriptors across imperative,
/// atomic-image (OSTree), and declarative (NixOS) package managers.
pub fn packages_namespace_descriptors(
    backend: &str,
    supports_upgrade: bool,
    supports_install_remove: bool,
) -> Vec<NamespaceDescriptor> {
    let pkg_param = ParamSpec {
        position: 0,
        name: "package".into(),
        value_type: ValueType::String,
        required: true,
        default: None,
        description: "Package name to install or remove (validated against shell metacharacters).".into(),
    };

    let mut out = vec![
        NamespaceDescriptor {
            namespace: "system.packages".into(),
            monikers: "packages,package,pkg".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection {
                record_type: "PackageRecord".into(),
            }
            .label(),
            backend: backend.into(),
            summary: "Installed software packages normalized across OS package managers (supports full LINQ filtering).".into(),
            elevation_required: false,
            example: "s2 packages where name ~ openssl".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.packages.updates".into(),
            monikers: "packages.updates,pkg.updates".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection {
                record_type: "PackageRecord".into(),
            }
            .label(),
            backend: backend.into(),
            summary: "Pending software package upgrades (read-only check; never triggers partial upgrades).".into(),
            elevation_required: false,
            example: "s2 fleet/all packages.updates where security=true".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.packages.suggestions".into(),
            monikers: "packages.suggestions,pkg.suggestions".into(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: ValueType::Collection { record_type: "PackageSuggestion".into() }.label(),
            backend: backend.into(),
            summary: "Optional packages matched to observed capabilities and missing helpers.".into(),
            elevation_required: false,
            example: "s2 packages.suggestions where category=media".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.packages.managers".into(),
            monikers: "packages.managers,pkg.managers".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "array".into(),
            backend: backend.into(),
            summary: "Detected host package managers with paradigm honesty (`imperative`, `image_atomic`, `declarative`).".into(),
            elevation_required: false,
            example: "s2 get packages.managers".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.packages.refresh".into(),
            monikers: "packages.refresh,pkg.refresh".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Refresh package repository metadata safely where supported by the host manager.".into(),
            elevation_required: true,
            example: "s2 run packages.refresh --dry-run".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
    ];

    if supports_upgrade {
        out.push(NamespaceDescriptor {
            namespace: "system.packages.upgrade".into(),
            monikers: "packages.upgrade,pkg.upgrade".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Upgrade pending software packages using the host's native package manager (`--dry-run` previews).".into(),
            elevation_required: true,
            example: "s2 run packages.upgrade --dry-run".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        });
    }

    if supports_install_remove {
        out.push(NamespaceDescriptor {
            namespace: "system.packages.suggestions.install".into(),
            monikers: "packages.suggestions.install,pkg.suggestions.install".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Install selected current suggestion IDs, or all installable suggestions when omitted.".into(),
            elevation_required: true,
            example: "s2 run packages.suggestions.install --dry-run".into(),
            params: vec![ParamSpec {
                position: 0,
                name: "ids".into(),
                value_type: ValueType::String,
                required: false,
                default: None,
                description: "Space-separated suggestion IDs. Omit to select all eligible suggestions.".into(),
            }],
            item_properties: Vec::new(),
        });
        out.push(NamespaceDescriptor {
            namespace: "system.packages.install".into(),
            monikers: "packages.install,pkg.install".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Install a named software package via the host's primary package manager (`--dry-run` previews).".into(),
            elevation_required: true,
            example: "s2 run packages.install ripgrep --dry-run".into(),
            params: vec![pkg_param.clone()],
            item_properties: Vec::new(),
        });
        out.push(NamespaceDescriptor {
            namespace: "system.packages.remove".into(),
            monikers: "packages.remove,pkg.remove".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Remove a named software package via the host's primary package manager (`--dry-run` previews).".into(),
            elevation_required: true,
            example: "s2 run packages.remove ripgrep --dry-run".into(),
            params: vec![pkg_param],
            item_properties: Vec::new(),
        });
    }

    out
}

/// Builds the canonical `system.update.*` capability descriptors (whole-machine software +
/// firmware update status, check, and async orchestrated run).
pub fn update_namespace_descriptors(
    backend: &str,
    supports_run: bool,
) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        NamespaceDescriptor {
            namespace: "system.update".into(),
            monikers: "update,updates".into(),
            kind: NamespaceKind::Subtree,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "object".into(),
            backend: backend.into(),
            summary: "Whole-machine auto-update status, software/security/firmware pending counts, tracks, and active async job progress (supports `watch update`).".into(),
            elevation_required: false,
            example: "s2 get update".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
        NamespaceDescriptor {
            namespace: "system.update.check".into(),
            monikers: "update.check".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Check for pending software and firmware updates without modifying installed state.".into(),
            elevation_required: false,
            example: "s2 run update.check --dry-run".into(),
            params: Vec::new(),
            item_properties: Vec::new(),
        },
    ];

    if supports_run {
        out.push(NamespaceDescriptor {
            namespace: "system.update.run".into(),
            monikers: "update.run".into(),
            kind: NamespaceKind::Action,
            access: NamespaceAccess::Exec,
            sensitivity: NamespaceSensitivity::Public,
            exposure: String::new(),
            availability: CapabilityAvailability::available(),
            value_type: "receipt".into(),
            backend: backend.into(),
            summary: "Trigger an asynchronous whole-machine software + firmware update job (`scope=all|software|security|firmware`, `reboot=never|if_needed`; stream progress via `s2 watch update`).".into(),
            elevation_required: true,
            example: "s2 fleet/all run update.run --dry-run".into(),
            params: vec![
                ParamSpec {
                    position: 0,
                    name: "scope".into(),
                    value_type: ValueType::String,
                    required: false,
                    default: Some("all".into()),
                    description: "Update scope: `all`, `software`, `security`, or `firmware`.".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "reboot".into(),
                    value_type: ValueType::String,
                    required: false,
                    default: Some("never".into()),
                    description: "Post-update reboot policy: `never` (default; flags `reboot_required`) or `if_needed`.".into(),
                },
            ],
            item_properties: Vec::new(),
        });
    }

    out
}
