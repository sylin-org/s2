use crate::NamespaceAccess;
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
        "system.clipboard.formats".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: None,
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.audio.recording.inventory".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            write: None,
            run: None,
        },
    );
    overrides.insert(
        "system.audio.playback.spectrum".into(),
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
    overrides.insert(
        "system.audio.playback.samples".into(),
        NamespaceRule {
            read: Some(TrustRing::Local),
            stream: Some(TrustRing::Local),
            ..Default::default()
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
    ///   `system.audio.recording.inventory/yeti.spectrum` matches `"system.audio.recording.inventory"`).
    /// - Picks the longest matching prefix override that defines a ring for `verb`, then falls
    ///   back to `self.defaults`, and finally to `TrustRing::Local`.
    pub fn effective_ceiling(
        &self,
        namespace: &str,
        verb: PolicyVerb,
        read_only_clamp: bool,
    ) -> TrustRing {
        let raw = |key: &str, op| self.provider_ceiling(key, op, read_only_clamp);
        let Ok(path) = crate::NamespacePath::parse(namespace) else {
            return raw(namespace, verb);
        };
        let Some(node) = crate::Catalog::resolve(&path) else {
            return TrustRing::Off;
        };
        let key = node.path;
        let mut limit = raw(key, verb);
        if path.item_key.is_some() {
            limit = limit.min(raw(&path.canonical, verb));
        }
        let mut restrict = |source: &str, op| limit = limit.min(raw(source, op));
        if key == "system.capability.transitions" {
            restrict("system.capability.inventory", PolicyVerb::Read);
            restrict("system.capability.inventory", PolicyVerb::Stream);
        }
        if key == "system.audio" || key == "system.audio.inventory" {
            for role in [
                "system.audio.recording.inventory",
                "system.audio.playback.inventory",
            ] {
                restrict(role, verb)
            }
        }
        if verb == PolicyVerb::Read {
            if node.shape == crate::catalog::Shape::Root
                && let Some(list) = crate::Catalog::lookup(&format!("{key}.inventory"))
            {
                restrict(list.path, verb)
            }
            if key.starts_with("system.power.battery") {
                restrict("system.power.battery.inventory", verb)
            }
            if key == "system.power" {
                for source in [
                    "system.power.source",
                    "system.power.wake_on_lan.inventory",
                    "system.power.reboot_required",
                    "system.power.battery.inventory",
                ] {
                    restrict(source, verb)
                }
            }
            if matches!(key, "system.audio.playback" | "system.audio.recording") {
                for field in ["volume", "muted", "default", "inventory"] {
                    restrict(&format!("{key}.{field}"), verb)
                }
            }
            if key.starts_with("system.compute.gpu") {
                restrict("system.device.inventory", verb)
            }
            if matches!(
                key,
                "system.compute.gpu.acceleration" | "system.storage.drive.health"
            ) {
                restrict("system.diagnostics", verb)
            }
            if key.starts_with("system.thermal") {
                restrict("system.thermal.readings", verb)
            }
            if key == "system.storage" {
                restrict("system.storage.volume.inventory", verb)
            }
        }
        if matches!(
            key,
            "system.power.readiness" | "system.condition.inventory" | "system.power.coverage"
        ) {
            restrict("system.power.battery.inventory", PolicyVerb::Read);
            restrict("system.thermal.readings", PolicyVerb::Read);
        }
        if node.sensitivity == crate::NamespaceSensitivity::Secret
            && !self
                .overrides
                .get(key)
                .is_some_and(|r| r.for_verb(verb).is_some())
        {
            limit = limit.min(TrustRing::Local)
        }
        limit
    }

    fn provider_ceiling(
        &self,
        namespace: &str,
        verb: PolicyVerb,
        read_only_clamp: bool,
    ) -> TrustRing {
        if read_only_clamp && matches!(verb, PolicyVerb::Write | PolicyVerb::Run) {
            return TrustRing::Off;
        }

        let raw_lower = namespace.trim().to_ascii_lowercase();
        let base = raw_lower.split(['/', '[']).next().unwrap_or_default();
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
        let ceiling = configured(&raw_lower, base, verb);
        if base == "system.condition.inventory"
            && matches!(verb, PolicyVerb::Read | PolicyVerb::Stream)
        {
            return ["system.power.readiness", "system.compute.memory.inventory"]
                .iter()
                .fold(
                    ceiling.min(configured(
                        "system.condition.inventory",
                        "system.condition.inventory",
                        PolicyVerb::Read,
                    )),
                    |limit, name| {
                        limit.min(self.provider_ceiling(name, PolicyVerb::Read, read_only_clamp))
                    },
                );
        }
        if matches!(base, "system.host.suitable" | "system.power.coverage")
            && matches!(verb, PolicyVerb::Read | PolicyVerb::Stream)
        {
            return ceiling.min(self.provider_ceiling(
                "system.power.readiness",
                PolicyVerb::Read,
                read_only_clamp,
            ));
        }
        if matches!(
            base,
            "system.thermal.readings" | "system.power.battery.inventory" | "system.power.source"
        ) && matches!(verb, PolicyVerb::Read | PolicyVerb::Stream)
        {
            if base != "system.thermal.readings" {
                return [
                    "system.power.battery.inventory",
                    "system.power.source",
                    "system.power",
                ]
                .into_iter()
                .fold(ceiling, |limit, name| {
                    limit.min(configured(name, name, PolicyVerb::Read))
                });
            }
            let input = "system.diagnostics";
            return ceiling.min(self.provider_ceiling(input, PolicyVerb::Read, read_only_clamp));
        }
        if base == "system.power.readiness" && matches!(verb, PolicyVerb::Read | PolicyVerb::Stream)
        {
            // Derived observations cannot expose any input beyond its own read ceiling.
            return [
                "system.power",
                "system.thermal.readings",
                "system.power.source",
                "system.power.inhibitors",
                "system.power.history",
                "system.power.wake_on_lan.inventory",
                "system.power.reboot_required",
            ]
            .iter()
            .fold(ceiling, |limit, source| {
                limit.min(self.provider_ceiling(source, PolicyVerb::Read, read_only_clamp))
            });
        }
        if matches!(
            base,
            "system.power.policy.awake" | "system.power.policy.restore"
        ) {
            // Both previews and live receipts expose the current policy.
            return ceiling.min(self.provider_ceiling(
                "system.power.policy",
                PolicyVerb::Read,
                read_only_clamp,
            ));
        }
        if base == "system.package.updates.install" {
            return ceiling
                .min(self.provider_ceiling("system.package.upgrade", verb, read_only_clamp))
                .min(self.provider_ceiling(
                    "system.package.updates",
                    PolicyVerb::Read,
                    read_only_clamp,
                ));
        }
        if base == "system.package.suggestion.install" {
            // A constrained installer must never widen the underlying install grant.
            return ceiling
                .min(self.provider_ceiling("system.package.install", verb, read_only_clamp))
                .min(self.provider_ceiling(
                    "system.package.suggestion.inventory",
                    PolicyVerb::Read,
                    read_only_clamp,
                ));
        }
        ceiling
    }

    /// Authorizes `caller` to invoke `verb` on `namespace` under this policy.
    // Keep the full structured denial in the public policy result.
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

        let (message, hint) = if read_only_clamp
            && matches!(verb, PolicyVerb::Write | PolicyVerb::Run)
        {
            (
                format!(
                    "`{verb_str}` on `{namespace}` is disabled because this daemon is running with read-only clamp enabled"
                ),
                "Restart the daemon without `--read-only` (or use `plan` where supported)."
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

    /// Compact exposure badge displayed in `s2 capability.inventory` (e.g. `"r:mesh w:local"`, `"stream:mesh"`).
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
        Some(crate::directories::state().join("policy.json"))
    }

    /// Parses a persisted policy JSON payload.
    ///
    /// Returns `Err` if the payload is malformed so callers can fail closed instead of
    /// silently loosening host exposure.
    pub fn parse_json_strict(raw: &str) -> Result<Self, String> {
        serde_json::from_str(raw).map_err(|e| format!("invalid capability policy JSON: {e}"))
    }

    const MAX_BYTES: usize = 1024 * 1024;
    pub fn read_file(path: &std::path::Path) -> std::io::Result<String> {
        use std::io::Read;
        let mut data = String::new();
        fs::File::open(path)?
            .take(Self::MAX_BYTES as u64 + 1)
            .read_to_string(&mut data)?;
        if data.len() > Self::MAX_BYTES {
            return Err(std::io::Error::other("Policy exceeds 1 MiB"));
        }
        Ok(data)
    }

    /// An absent file uses defaults. Invalid startup state fails closed.
    pub fn load_or_default() -> Self {
        let Some(path) = Self::default_policy_path() else {
            return Self::default();
        };
        match Self::read_file(&path)
            .and_then(|raw| Self::parse_json_strict(&raw).map_err(std::io::Error::other))
        {
            Ok(policy) => policy,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                eprintln!("Cannot load policy ({e}). Using local only.");
                Self::for_posture(PolicyPosture::LocalOnly)
            }
        }
    }

    pub fn save_default(&self) -> Result<(), String> {
        let path = Self::default_policy_path().ok_or("No policy directory")?;
        self.save_to(&path)
    }

    /// Stage a complete replacement beside the destination. A failed write
    /// leaves the previous file intact, including when rename is refused.
    pub fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        if data.len() > Self::MAX_BYTES {
            return Err("Policy exceeds 1 MiB".into());
        }
        replace_private_file(path, &data)
    }
}

/// Same-directory replacement for private per-user state.
pub fn replace_private_file(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or("Missing state directory")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let temp = parent.join(format!(
        ".s2-{}-{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = options.open(&temp).map_err(|e| e.to_string())?;
    let written = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = written.and_then(|_| fs::rename(&temp, path)) {
        let _ = fs::remove_file(&temp);
        return Err(format!("State replacement failed ({error})"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_replace_is_bounded_and_does_not_overwrite_a_directory() {
        let dir = std::env::temp_dir().join(format!(
            "s2-policy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("policy.json");
        let mut policy = CapabilityPolicy::default();
        policy.save_to(&path).unwrap();
        policy = CapabilityPolicy::for_posture(PolicyPosture::LocalOnly);
        policy.save_to(&path).unwrap();
        let read = || CapabilityPolicy::read_file(&path).unwrap();
        assert_eq!(
            CapabilityPolicy::parse_json_strict(&read()).unwrap(),
            policy
        );
        policy
            .overrides
            .insert("x".repeat(CapabilityPolicy::MAX_BYTES), Default::default());
        assert!(policy.save_to(&path).is_err());
        assert_eq!(
            CapabilityPolicy::parse_json_strict(&read())
                .unwrap()
                .posture,
            PolicyPosture::LocalOnly
        );
        assert!(CapabilityPolicy::default().save_to(&dir).is_err());
        fs::write(&path, vec![b' '; CapabilityPolicy::MAX_BYTES + 1]).unwrap();
        assert!(CapabilityPolicy::read_file(&path).is_err());
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn conditions_respect_read_and_stream_boundaries() {
        for source in [
            "system.compute.memory.inventory",
            "system.condition.inventory",
            "system.power.readiness",
        ] {
            let mut p = CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
            p.overrides.entry(source.into()).or_default().read = Some(TrustRing::Local);
            for verb in [PolicyVerb::Read, PolicyVerb::Stream] {
                assert!(
                    p.check("system.condition.inventory", verb, TrustRing::Mesh, true)
                        .is_err()
                );
                assert!(
                    p.check(
                        "system.condition.inventory/memory.pressure",
                        verb,
                        TrustRing::Mesh,
                        true
                    )
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn readiness_respects_all_source_ceilings() {
        for source in [
            "system.power",
            "system.thermal.readings",
            "system.diagnostics",
            "system.power.battery.inventory",
            "system.power.wake_on_lan.inventory",
            "system.power.reboot_required",
            "system.power.source",
            "system.power.inhibitors",
            "system.power.history",
        ] {
            let mut policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
            let name = "system.power.readiness";
            policy.overrides.entry(name.into()).or_default().read = Some(TrustRing::Lan);
            policy.overrides.entry(source.into()).or_default().read = Some(TrustRing::Local);
            assert_eq!(
                policy.effective_ceiling(name, PolicyVerb::Read, false),
                TrustRing::Local
            );
            assert!(
                policy
                    .check(name, PolicyVerb::Read, TrustRing::Mesh, true)
                    .is_err()
            );
            assert!(
                policy
                    .check(
                        "system.condition.inventory",
                        PolicyVerb::Read,
                        TrustRing::Mesh,
                        true
                    )
                    .is_err()
            );
            assert!(
                policy
                    .check(
                        "system.condition.inventory/thermal.pressure",
                        PolicyVerb::Stream,
                        TrustRing::Mesh,
                        true
                    )
                    .is_err()
            );
            assert!(
                policy
                    .check(
                        "system.power.coverage",
                        PolicyVerb::Read,
                        TrustRing::Mesh,
                        true
                    )
                    .is_err()
            );
            assert!(
                policy
                    .check(
                        "system.host.suitable",
                        PolicyVerb::Read,
                        TrustRing::Mesh,
                        true
                    )
                    .is_err()
            );
        }
    }

    #[test]
    fn suggestion_install_cannot_bypass_package_install_or_read_only() {
        let mut policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMeshOps);
        let ns = "system.package.suggestion.install";
        policy.overrides.entry(ns.into()).or_default().run = Some(TrustRing::Lan);
        policy
            .overrides
            .entry("system.package.install".into())
            .or_default()
            .run = Some(TrustRing::Local);
        assert_eq!(
            policy.effective_ceiling(ns, PolicyVerb::Run, false),
            TrustRing::Local
        );
        assert_eq!(
            policy.effective_ceiling(ns, PolicyVerb::Run, true),
            TrustRing::Off
        );
        policy
            .overrides
            .entry("system.package.suggestion.inventory".into())
            .or_default()
            .read = Some(TrustRing::Off);
        assert_eq!(
            policy.effective_ceiling(ns, PolicyVerb::Run, false),
            TrustRing::Off
        );
    }

    #[test]
    fn parse_json_strict_rejects_malformed_policy_for_fail_closed_handling() {
        assert!(CapabilityPolicy::parse_json_strict("{not valid json").is_err());
        let ok = CapabilityPolicy::for_posture(PolicyPosture::LocalOnly);
        let serialized = serde_json::to_string(&ok).unwrap();
        assert_eq!(
            CapabilityPolicy::parse_json_strict(&serialized).unwrap(),
            ok
        );
    }
}
