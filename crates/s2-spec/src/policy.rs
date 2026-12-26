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
    overrides.insert("system.audio.playback.samples".into(), NamespaceRule {
        read: Some(TrustRing::Local), stream: Some(TrustRing::Local),
        ..Default::default()
    });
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
        return rest.starts_with(['.', '/', '[']);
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
        let raw = |name: &str, op| self.provider_ceiling(name, op, read_only_clamp);
        let direct = raw(namespace, verb);
        let Ok(path) = crate::NamespacePath::parse(namespace) else { return direct };
        let mut limit = direct;
        let mut restrict = |name: &str, op| limit = limit.min(raw(name, op));
        let root = path.collection.as_deref().unwrap_or(&path.canonical);
        if let Some(node) = crate::manifest::resolve(&path) {
            restrict(node.path, verb);
            let provider_verb = if node.provider == "system.services" && verb == PolicyVerb::Run {
                PolicyVerb::Write
            } else {
                verb
            };
            restrict(node.provider, provider_verb);
            if let Some(id) = &path.item_key {
                let role = match root {
                    "system.audio.playback" => Some("playback"),
                    "system.audio.recording" => Some("recording"),
                    _ => None,
                };
                if let Some(role) = role {
                    let suffix = path.member.as_ref().map_or(String::new(), |m| format!(".{m}"));
                    restrict(&format!("system.audio.devices.{role}/{id}{suffix}"), verb);
                } else {
                    restrict(&format!("{}/{id}", node.provider), provider_verb);
                }
            }
        }
        if root == "system.capability.transitions" && verb == PolicyVerb::Stream {
            for source in ["system.capability.inventory", "system.telemetry.capabilities"] {
                restrict(source, PolicyVerb::Read);
                restrict(source, PolicyVerb::Stream);
            }
        }
        if matches!(root, "system.audio" | "system.audio.inventory" | "system.audio.devices") {
            restrict("system.audio.devices.recording", verb);
            restrict("system.audio.recording", verb);
        }
        if root.starts_with("system.audio.recording") || root=="system.audio.device.recording" {
            restrict("system.audio.devices.recording",verb);
        }
        // Streams can enter through an existing adapter identity as well.
        if verb == PolicyVerb::Stream {
            let role = match root {
                "system.audio.devices.recording" => Some("recording"),
                "system.audio.devices.playback" => Some("playback"),
                _ => None,
            };
            if let Some(role)=role {
                let canonical=format!("system.audio.{role}");
                restrict(&canonical,verb);
                if let Some(id)=path.item_key.as_deref() {
                    restrict(&format!("{canonical}/{id}.spectrum"),verb);
                    restrict(&format!("{canonical}.spectrum"),verb);
                } else {
                    restrict(&format!("{canonical}.inventory"),verb);
                    if role=="recording" { restrict(&format!("{canonical}.spectrum"),verb); }
                }
            }
        }
        if root == "system.audio.devices.recording" { restrict("system.audio.recording", verb); }
        if root == "system.audio.spectrum" && self.overrides.keys().any(|key| matches_prefix("system.audio.playback.spectrum", &key.to_ascii_lowercase())) {
            restrict("system.audio.playback.spectrum", verb);
        }
        if path.item_key.is_some() && crate::manifest::resolve(&path).is_none()
            && let Some(inventory) = crate::manifest::lookup(&format!("{root}.inventory"))
        {
            restrict(inventory.path, verb);
            restrict(inventory.provider, verb);
        }
        if matches!(root, "system.power.battery" | "system.audio.playback" | "system.audio.recording") && verb == PolicyVerb::Read {
            restrict(&format!("{root}.inventory"),verb);
        }
        if matches!(root,"system.audio.playback"|"system.audio.recording") {
            for field in ["volume","muted","default","inventory"] {
                restrict(&format!("{root}.{field}"),verb);
            }
        }
        if root=="system.power" && verb==PolicyVerb::Read {
            for name in ["system.power.telemetry","system.power.wol","system.power.reboot_required","system.power.battery"] {
                restrict(name,verb);
            }
        }
        if matches!(root,"system.power.readiness"|"system.conditions"|"system.condition.inventory"|"system.power.coverage"|"system.telemetry.suitable") {
            restrict("system.power.battery",PolicyVerb::Read);
            restrict("system.thermal.readings",PolicyVerb::Read);
        }
        if verb == PolicyVerb::Stream && crate::manifest::resolve(&path).is_some_and(|n| n.path.ends_with(".samples")
            && !self.overrides.get(n.path).is_some_and(|r| r.stream.is_some())) {
            limit = limit.min(TrustRing::Local);
        }
        limit
    }

    fn provider_ceiling(&self, namespace: &str, verb: PolicyVerb, read_only_clamp: bool) -> TrustRing {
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

        let configured = |raw_lower: &str, base: &str, verb: PolicyVerb| {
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
                    matches_prefix(raw_lower, &prefix)
                } else {
                    matches_prefix(base, &prefix) || matches_prefix(raw_lower, &prefix)
                };
                if matched && best.is_none_or(|(best_len, _)| prefix.len() > best_len) {
                    best = Some((prefix.len(), ring));
                }
            }

            best.map(|(_, ring)| ring)
                .or_else(|| self.defaults.for_verb(verb))
                .unwrap_or(TrustRing::Local)
        };
        let ceiling = configured(&raw_lower,base,verb);
        if base == "system.conditions" && matches!(verb,PolicyVerb::Read | PolicyVerb::Stream) {
            return ["system.power.readiness", "system.telemetry.memory"]
                .iter().fold(ceiling.min(configured("system.conditions","system.conditions",PolicyVerb::Read)), |limit, name|
                    limit.min(self.provider_ceiling(name,PolicyVerb::Read,read_only_clamp)));
        }
        if matches!(base,"system.telemetry.suitable" | "system.power.coverage") && matches!(verb,PolicyVerb::Read | PolicyVerb::Stream) {
            return ceiling.min(self.provider_ceiling("system.power.readiness", PolicyVerb::Read, read_only_clamp));
        }
        if matches!(base, "system.power.thermal" | "system.power.batteries" | "system.power.telemetry")
            && matches!(verb, PolicyVerb::Read | PolicyVerb::Stream)
        {
            if base != "system.power.thermal" {
                return ["system.power.batteries","system.power.telemetry","system.power"].into_iter()
                    .fold(ceiling,|limit,name|limit.min(configured(name,name,PolicyVerb::Read)));
            }
            let input = "system.diagnostics";
            return ceiling.min(self.provider_ceiling(input, PolicyVerb::Read, read_only_clamp));
        }
        if base == "system.power.readiness" && matches!(verb, PolicyVerb::Read | PolicyVerb::Stream) {
            // Derived observations cannot expose any input beyond its own read ceiling.
            return ["system.power", "system.power.thermal", "system.power.telemetry", "system.power.inhibitors",
                    "system.power.history", "system.power.wol", "system.power.reboot_required"]
                .iter().fold(ceiling, |limit, source| {
                    limit.min(self.provider_ceiling(source, PolicyVerb::Read, read_only_clamp))
                });
        }
        if base == "system.packages.suggestions.install" {
            // A constrained installer must never widen the underlying install grant.
            return ceiling
                .min(self.provider_ceiling("system.packages.install", verb, read_only_clamp))
                .min(self.provider_ceiling("system.packages.suggestions", PolicyVerb::Read, read_only_clamp));
        }
        ceiling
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

    /// Parses a persisted policy JSON payload.
    ///
    /// Returns `Err` if the payload is malformed so callers can fail closed instead of
    /// silently loosening host exposure.
    pub fn parse_json_strict(raw: &str) -> Result<Self, String> {
        serde_json::from_str(raw).map_err(|e| format!("invalid capability policy JSON: {e}"))
    }

    /// Loads `~/.s2/policy.json` if present; returns [`CapabilityPolicy::default`] only when
    /// no policy file exists.
    ///
    /// If the policy file exists but cannot be read or fails to parse, logs a warning to
    /// stderr and fails closed to [`PolicyPosture::LocalOnly`].
    pub fn load_or_default() -> Self {
        let Some(path) = Self::default_policy_path() else {
            return Self::default();
        };
        let raw = match fs::read_to_string(&path) {
            Ok(content) => content,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(err) => {
                eprintln!(
                    "s2: warning: failed to read policy file `{}` ({err}); failing closed to `local_only` posture",
                    path.display()
                );
                return Self::for_posture(PolicyPosture::LocalOnly);
            }
        };
        match Self::parse_json_strict(&raw) {
            Ok(policy) => policy,
            Err(err) => {
                eprintln!(
                    "s2: warning: malformed policy file `{}` ({err}); failing closed to `local_only` posture",
                    path.display()
                );
                Self::for_posture(PolicyPosture::LocalOnly)
            }
        }
    }

    /// Persists this policy as pretty-printed JSON to `~/.s2/policy.json` (`0600` on Unix).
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
            .map_err(|e| format!("failed to write policy file `{}`: {e}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(0o600);
            fs::set_permissions(&path, perms).map_err(|e| {
                format!(
                    "failed to set 0600 permissions on policy file `{}`: {e}",
                    path.display()
                )
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_respect_read_and_stream_boundaries() {
        for source in ["system.telemetry.memory","system.conditions","system.power.readiness"] {
            let mut p=CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
            p.overrides.entry(source.into()).or_default().read=Some(TrustRing::Local);
            for verb in [PolicyVerb::Read,PolicyVerb::Stream] {
                assert!(p.check("system.conditions",verb,TrustRing::Mesh,true).is_err());
                assert!(p.check("system.conditions/memory.pressure",verb,TrustRing::Mesh,true).is_err());
            }
        }
    }

    #[test]
    fn readiness_respects_all_source_ceilings() {
        for source in ["system.power", "system.power.thermal", "system.diagnostics", "system.power.batteries", "system.power.wol", "system.power.reboot_required",
                       "system.power.telemetry", "system.power.inhibitors", "system.power.history"] {
            let mut policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
            let name = "system.power.readiness";
            policy.overrides.entry(name.into()).or_default().read = Some(TrustRing::Lan);
            policy.overrides.entry(source.into()).or_default().read = Some(TrustRing::Local);
            assert_eq!(policy.effective_ceiling(name, PolicyVerb::Read, false), TrustRing::Local);
            assert!(policy.check(name, PolicyVerb::Read, TrustRing::Mesh, true).is_err());
            assert!(policy.check("system.conditions", PolicyVerb::Read, TrustRing::Mesh, true).is_err());
            assert!(policy.check("system.conditions/thermal.pressure", PolicyVerb::Stream, TrustRing::Mesh, true).is_err());
            assert!(policy.check("system.power.coverage", PolicyVerb::Read, TrustRing::Mesh, true).is_err());
            assert!(policy.check("system.telemetry.suitable", PolicyVerb::Read, TrustRing::Mesh, true).is_err());
        }
    }

    #[test]
    fn suggestion_install_cannot_bypass_package_install_or_read_only() {
        let mut policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
        let ns = "system.packages.suggestions.install";
        policy.overrides.entry(ns.into()).or_default().run = Some(TrustRing::Lan);
        policy.overrides.entry("system.packages.install".into()).or_default().run = Some(TrustRing::Local);
        assert_eq!(policy.effective_ceiling(ns, PolicyVerb::Run, false), TrustRing::Local);
        assert_eq!(policy.effective_ceiling(ns, PolicyVerb::Run, true), TrustRing::Off);
        policy.overrides.entry("system.packages.suggestions".into()).or_default().read = Some(TrustRing::Off);
        assert_eq!(policy.effective_ceiling(ns, PolicyVerb::Run, false), TrustRing::Off);
    }

    #[test]
    fn parse_json_strict_rejects_malformed_policy_for_fail_closed_handling() {
        assert!(CapabilityPolicy::parse_json_strict("{not valid json").is_err());
        let ok = CapabilityPolicy::for_posture(PolicyPosture::LocalOnly);
        let serialized = serde_json::to_string(&ok).unwrap();
        assert_eq!(CapabilityPolicy::parse_json_strict(&serialized).unwrap(), ok);
    }
}
