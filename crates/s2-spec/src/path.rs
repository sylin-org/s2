use serde::{Deserialize, Serialize};
use std::fmt;

use crate::Catalog;
/// Parsed, normalized capability namespace path.
///
/// Dots separate namespace hierarchy (`system.audio.playback.inventory`), while a slash
/// separates a collection instance key (`system.audio.playback.inventory/stereo-mix.volume`).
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

impl NamespacePath {
    pub fn is_valid_item_key(key: &str) -> bool {
        !key.is_empty()
            && !key.chars().any(char::is_whitespace)
            && !key.contains(['/', '[', ']', '\\'])
    }
}

fn resolve_head(head: &str) -> Result<String, String> {
    Catalog::resolve_path(head)
        .map(|n| n.path.into())
        .ok_or_else(|| format!("unknown resource '{head}'"))
}
impl NamespacePath {
    /// Per-item policy address for an already bound collection and member.
    /// An inventory key may contain native characters outside the CLI grammar.
    /// Use the original key for dispatch, never parse this address as a command.
    pub fn item_policy_key(collection: &str, key: &str, member: Option<&str>) -> String {
        match member {
            Some(m) if key.contains('.') => format!("{collection}[{key}].{m}"),
            None if key.contains('.') => format!("{collection}[{key}]"),
            Some(m) => format!("{collection}/{key}.{m}"),
            None => format!("{collection}/{key}"),
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let path = Self::parse_selector(raw)?;
        Catalog::resolve(&path).ok_or_else(|| format!("unknown resource '{raw}'"))?;
        Ok(path)
    }

    fn parse_selector(raw: &str) -> Result<Self, String> {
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
                return Err(format!("invalid namespace path `{trimmed}`: unmatched `]`"));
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
            if !Self::is_valid_item_key(raw_key) {
                return Err(format!("invalid item key `{raw_key}` in `{trimmed}`"));
            }

            let collection = resolve_head(lhs)?;
            let item_key = raw_key.to_owned();
            let member = if after_close.is_empty() {
                None
            } else if let Some(rest) = after_close.strip_prefix('.') {
                let parts: Vec<&str> = rest.split('.').collect();
                if parts.iter().any(|p| !is_valid_ns_segment(p)) {
                    return Err(format!("invalid item member `{rest}` in `{trimmed}`"));
                }
                Some(rest.to_owned())
            } else {
                return Err(format!(
                    "invalid suffix `{after_close}` after `]` in `{trimmed}` (expected `.member`)"
                ));
            };

            let canonical = Self::item_policy_key(&collection, &item_key, member.as_deref());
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

            let collection = resolve_head(lhs)?;
            let (raw_key, member) = if let Some((k, rest)) = rhs.split_once('.') {
                let parts: Vec<&str> = rest.split('.').collect();
                if parts.iter().any(|p| !is_valid_ns_segment(p)) {
                    return Err(format!("invalid item member `{rest}` in `{trimmed}`"));
                }
                (k, Some(rest.to_owned()))
            } else {
                (rhs, None)
            };

            if !Self::is_valid_item_key(raw_key) {
                return Err(format!("invalid item key `{raw_key}` in `{trimmed}`"));
            }

            let item_key = raw_key.to_owned();
            let canonical = Self::item_policy_key(&collection, &item_key, member.as_deref());
            return Ok(Self {
                canonical,
                collection: Some(collection),
                item_key: Some(item_key),
                member,
            });
        }

        let canonical = resolve_head(trimmed)?;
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

    /// Capture and preview support both the primary display and a keyed monitor.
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
            ("system.display", Some("capture")) => Some((Some(item_key), false)),
            ("system.display", Some("preview")) => Some((Some(item_key), true)),
            _ => None,
        }
    }
}
