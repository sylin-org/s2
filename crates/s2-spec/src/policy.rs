use crate::namespace::NamespaceAccess;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::PathBuf;

/// 4-ring capability trust hierarchy controlling who may read, stream, write, or execute a namespace.
///
/// Ordering is strictly increasing in exposure:
/// `Off (0) < Local (1) < Mesh (2) < Lan (3)`.
///
/// A policy ceiling `self` allows `caller` when `self != Off`, `caller != Off`, and `caller <= self`:
/// - `Off` denies everyone.
/// - `Local` allows only `Local`.
/// - `Mesh` allows `Local` and `Mesh`, denying `Lan`.
/// - `Lan` allows `Local`, `Mesh`, and `Lan`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustRing {
    Off = 0,
    Local = 1,
    Mesh = 2,
    Lan = 3,
}

impl TrustRing {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Local => "local",
            Self::Mesh => "mesh",
            Self::Lan => "lan",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "deny" => Some(Self::Off),
            "local" | "loopback" => Some(Self::Local),
            "mesh" | "verified" => Some(Self::Mesh),
            "lan" | "ambient" | "open" => Some(Self::Lan),
            _ => None,
        }
    }

    /// Returns `true` when this ring ceiling permits a caller at trust level `caller`.
    pub fn allows(self, caller: TrustRing) -> bool {
        if self == Self::Off {
            return false;
        }
        caller != Self::Off && caller <= self
    }
}

impl fmt::Display for TrustRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Capability operation verb evaluated against [`CapabilityPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyVerb {
    Read,
    Stream,
    Write,
    Run,
}

impl PolicyVerb {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Stream => "stream",
            Self::Write => "write",
            Self::Run => "run",
        }
    }
}

impl fmt::Display for PolicyVerb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// High-level security posture presets supplying default trust ceilings per verb.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyPosture {
    /// Strictest posture: `read=local, stream=local, write=local, run=local`.
    LocalOnly,
    /// Recommended default posture: `read=mesh, stream=mesh, write=local, run=local`.
    #[default]
    TrustedMesh,
    /// Operator mesh posture: `read=mesh, stream=mesh, write=mesh, run=mesh` while retaining
    /// all strict Local/Off privacy rings (`display.capture`, `clipboard`, `console`, `file.read`,
    /// `audio.devices.recording`) and rejecting unverified LAN mutations.
    TrustedMeshOps,
    /// Open LAN read/stream telemetry with local-only writes/actions:
    /// `read=lan, stream=lan, write=local, run=local`.
    OpenLanRead,
}

impl PolicyPosture {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LocalOnly => "local_only",
            Self::TrustedMesh => "trusted_mesh",
            Self::TrustedMeshOps => "trusted_mesh_ops",
            Self::OpenLanRead => "open_lan_read",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "local_only" | "local" => Some(Self::LocalOnly),
            "trusted_mesh" | "mesh" => Some(Self::TrustedMesh),
            "trusted_mesh_ops" | "mesh_ops" | "mesh_admin" | "operator" => {
                Some(Self::TrustedMeshOps)
            }
            "open_lan_read" | "lan" | "open_lan" => Some(Self::OpenLanRead),
            _ => None,
        }
    }

    /// Default per-verb trust ring ceilings for this posture.
    pub fn default_rule(self) -> NamespaceRule {
        match self {
            Self::LocalOnly => NamespaceRule {
                read: Some(TrustRing::Local),
                stream: Some(TrustRing::Local),
                write: Some(TrustRing::Local),
                run: Some(TrustRing::Local),
            },
            Self::TrustedMesh => NamespaceRule {
                read: Some(TrustRing::Mesh),
                stream: Some(TrustRing::Mesh),
                write: Some(TrustRing::Local),
                run: Some(TrustRing::Local),
            },
            Self::TrustedMeshOps => NamespaceRule {
                read: Some(TrustRing::Mesh),
                stream: Some(TrustRing::Mesh),
                write: Some(TrustRing::Mesh),
                run: Some(TrustRing::Mesh),
            },
            Self::OpenLanRead => NamespaceRule {
                read: Some(TrustRing::Lan),
                stream: Some(TrustRing::Lan),
                write: Some(TrustRing::Local),
                run: Some(TrustRing::Local),
            },
        }
    }
}

impl fmt::Display for PolicyPosture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Optional per-verb trust ring overrides for a capability namespace prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<TrustRing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<TrustRing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<TrustRing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TrustRing>,
}

impl NamespaceRule {
    pub fn for_verb(&self, verb: PolicyVerb) -> Option<TrustRing> {
        match verb {
            PolicyVerb::Read => self.read,
            PolicyVerb::Stream => self.stream,
            PolicyVerb::Write => self.write,
            PolicyVerb::Run => self.run,
        }
    }

    pub fn set_verb(&mut self, verb: PolicyVerb, ring: Option<TrustRing>) {
        match verb {
            PolicyVerb::Read => self.read = ring,
            PolicyVerb::Stream => self.stream = ring,
            PolicyVerb::Write => self.write = ring,
            PolicyVerb::Run => self.run = ring,
        }
    }
}

/// Structured denial returned when a caller fails capability policy authorization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDenial {
    pub namespace: String,
    pub verb: String,
    pub required_ring: String,
    pub caller_ring: String,
    pub message: String,
    pub hint: String,
}

/// Host-local 4-ring capability authorization policy persisted at `~/.s2/policy.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityPolicy {
    pub posture: PolicyPosture,
    pub defaults: NamespaceRule,
    #[serde(default)]
    pub overrides: BTreeMap<String, NamespaceRule>,
}

fn builtin_privacy_overrides() -> BTreeMap<String, NamespaceRule> {
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "system.clipboard".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Off),
            write: Some(TrustRing::Local),
            run: None,
        },
    );
    overrides.insert(
        "system.clipboard.mime".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: None,
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.audio.devices.recording".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.audio.spectrum".into(),
        NamespaceRule {
            read: None,
            stream: Some(TrustRing::Mesh),
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.display.capture".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.display.preview".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.display.virtual".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            write: Some(TrustRing::Local),
            run: Some(TrustRing::Local),
        },
    );
    overrides.insert(
        "system.file.read".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.console".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            write: Some(TrustRing::Off),
            run: Some(TrustRing::Off),
        },
    );
    overrides
}

impl Default for CapabilityPolicy {
    fn default() -> Self {
        Self::for_posture(PolicyPosture::TrustedMesh)
    }
}

fn matches_prefix(target: &str, prefix: &str) -> bool {
    if target == prefix {
        return true;
    }
    if let Some((head, tail)) = prefix.split_once('*') {
        return target.starts_with(head)
            && target.ends_with(tail)
            && target.len() >= head.len() + tail.len();
    }
    if let Some(rest) = target.strip_prefix(prefix) {
        return rest.starts_with('.') || rest.starts_with('/');
    }
    false
}

impl CapabilityPolicy {
    /// Builds a policy for `posture` with standard built-in privacy and safety overrides.
    pub fn for_posture(posture: PolicyPosture) -> Self {
        Self {
            posture,
            defaults: posture.default_rule(),
            overrides: builtin_privacy_overrides(),
        }
    }

    /// Computes the effective [`TrustRing`] ceiling for `(namespace, verb)`.
    ///
    /// - When `read_only_clamp` is `true`, `Write` and `Run` are unconditionally clamped to `Off`.
    /// - Strips any `/<item_key>...` suffix when matching namespace prefix overrides (so e.g.
    ///   `system.audio.devices.recording/yeti.spectrum` matches `"system.audio.devices.recording"`).
    /// - Picks the longest matching prefix override that defines a ring for `verb`, then falls
    ///   back to `self.defaults`, and finally to `TrustRing::Local`.
    pub fn effective_ceiling(
        &self,
        namespace: &str,
        verb: PolicyVerb,
        read_only_clamp: bool,
    ) -> TrustRing {
        if read_only_clamp && matches!(verb, PolicyVerb::Write | PolicyVerb::Run) {
            return TrustRing::Off;
        }

        let raw_lower = namespace.trim().to_ascii_lowercase();
        let base = match raw_lower.split_once('/') {
            Some(("system.display.monitors", rhs)) if rhs.ends_with(".capture") => {
                "system.display.capture"
            }
            Some(("system.display.monitors", rhs)) if rhs.ends_with(".preview") => {
                "system.display.preview"
            }
            Some((lhs, _)) => lhs,
            None => raw_lower.as_str(),
        };

        let mut best: Option<(usize, TrustRing)> = None;
        for (raw_prefix, rule) in &self.overrides {
            let Some(ring) = rule.for_verb(verb) else {
                continue;
            };
            let prefix = raw_prefix.trim().to_ascii_lowercase();
            if prefix.is_empty() {
                continue;
            }
            let matched = if prefix.contains('/') {
                matches_prefix(&raw_lower, &prefix)
            } else {
                matches_prefix(base, &prefix) || matches_prefix(&raw_lower, &prefix)
            };
            if matched && best.is_none_or(|(best_len, _)| prefix.len() > best_len) {
                best = Some((prefix.len(), ring));
            }
        }

        if let Some((_, ring)) = best {
            return ring;
        }

        self.defaults.for_verb(verb).unwrap_or(TrustRing::Local)
    }

    /// Authorizes `caller` to invoke `verb` on `namespace` under this policy.
    #[allow(clippy::result_large_err)]
    pub fn check(
        &self,
        namespace: &str,
        verb: PolicyVerb,
        caller: TrustRing,
        read_only_clamp: bool,
    ) -> Result<(), PolicyDenial> {
        let ceiling = self.effective_ceiling(namespace, verb, read_only_clamp);
        if ceiling.allows(caller) {
            return Ok(());
        }

        let verb_str = verb.as_str();
        let req_str = ceiling.as_str();
        let caller_str = caller.as_str();

        let (message, hint) = if read_only_clamp && matches!(verb, PolicyVerb::Write | PolicyVerb::Run)
        {
            (
                format!(
                    "`{verb_str}` on `{namespace}` is disabled because this daemon is running with read-only clamp enabled"
                ),
                "Restart the daemon without `--read-only` (or use `--dry-run` where supported)."
                    .to_owned(),
            )
        } else if ceiling == TrustRing::Off {
            (
                format!(
                    "`{verb_str}` on `{namespace}` is explicitly disabled (`off`) by capability policy"
                ),
                format!(
                    "Update `~/.s2/policy.json` overrides for `{namespace}` to allow `{verb_str}` if intended."
                ),
            )
        } else {
            (
                format!(
                    "caller in `{caller_str}` ring is not permitted to `{verb_str}` `{namespace}` (maximum allowed ring: `{req_str}`)"
                ),
                format!(
                    "Authenticate from `{req_str}` (or stricter) trust ring, or adjust `~/.s2/policy.json` posture/overrides."
                ),
            )
        };

        Err(PolicyDenial {
            namespace: namespace.to_owned(),
            verb: verb_str.to_owned(),
            required_ring: req_str.to_owned(),
            caller_ring: caller_str.to_owned(),
            message,
            hint,
        })
    }

    /// Compact exposure badge displayed in `s2 capabilities` (e.g. `"r:mesh w:local"`, `"stream:mesh"`).
    pub fn effective_exposure_summary(
        &self,
        namespace: &str,
        access: NamespaceAccess,
        is_stream: bool,
        read_only_clamp: bool,
    ) -> String {
        if is_stream {
            let s = self.effective_ceiling(namespace, PolicyVerb::Stream, read_only_clamp);
            return format!("stream:{}", s.as_str());
        }
        match access {
            NamespaceAccess::Ro => {
                let r = self.effective_ceiling(namespace, PolicyVerb::Read, read_only_clamp);
                format!("r:{}", r.as_str())
            }
            NamespaceAccess::Rw => {
                let r = self.effective_ceiling(namespace, PolicyVerb::Read, read_only_clamp);
                let w = self.effective_ceiling(namespace, PolicyVerb::Write, read_only_clamp);
                format!("r:{} w:{}", r.as_str(), w.as_str())
            }
            NamespaceAccess::Exec => {
                let run = self.effective_ceiling(namespace, PolicyVerb::Run, read_only_clamp);
                format!("run:{}", run.as_str())
            }
        }
    }

    /// Resolves the default user policy file path (`~/.s2/policy.json`) via `USERPROFILE` or `HOME`.
    pub fn default_policy_path() -> Option<PathBuf> {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        if home.is_empty() {
            return None;
        }
        let mut path = PathBuf::from(home);
        path.push(".s2");
        path.push("policy.json");
        Some(path)
    }

    /// Loads `~/.s2/policy.json` if present and valid; otherwise returns [`CapabilityPolicy::default`].
    pub fn load_or_default() -> Self {
        let Some(path) = Self::default_policy_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Persists this policy as pretty-printed JSON to `~/.s2/policy.json`.
    pub fn save_default(&self) -> Result<(), String> {
        let path = Self::default_policy_path()
            .ok_or_else(|| "cannot resolve home directory (USERPROFILE/HOME not set)".to_owned())?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("failed to create policy directory `{}`: {e}", parent.display())
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize capability policy: {e}"))?;
        fs::write(&path, json)
            .map_err(|e| format!("failed to write policy file `{}`: {e}", path.display()))
    }
}
