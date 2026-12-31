use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
// Internally tagged enums may buffer arbitrary-precision JSON numbers as maps.
pub(crate) fn read_float<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    serde_json::Value::deserialize(d)?
        .as_f64()
        .ok_or_else(|| serde::de::Error::custom("expected a number"))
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

/// Transactional receipt returned by `s2 set <ns> ...` and `s2 <ns> plan|do <verb> ...`.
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
