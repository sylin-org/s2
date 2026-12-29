//! Canonical resources are composed from the declarations in each context.
//! This layer knows paths, not legacy spellings or platform providers.
use crate::{NamespaceRule, NamespaceSensitivity, PolicyVerb, TrustRing, context};
use linqr::entity::Schema;
use linqr_wire::{Questions, WireError, WireLimits, WireQuery, WireResponse};
mod contracts;
pub use contracts::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Root,
    Inventory,
    Table,
    Read,
    Control,
    Action,
    Stream,
}

#[derive(Debug)]
pub struct ResourceNode {
    pub path: &'static str,
    pub shape: Shape,
    pub value_type: &'static str,
    pub verbs: &'static [PolicyVerb],
    pub sensitivity: NamespaceSensitivity,
    pub default_policy: NamespaceRule,
    pub summary: &'static str,
    pub watch: Option<WatchContract>,
    pub provider: ProviderContract,
    pub presentation: PresentationHint,
    pub ops: &'static [OperationSpec],
    pub params: &'static [StaticParam],
    pub elevation: ElevationHint,
    pub(crate) field_info: fn(&str) -> (bool, &'static str),
    pub describe: Option<Describe>,
    merge: Option<Merge>,
    pub schema: Option<fn() -> &'static Schema>,
    identity_columns: &'static [&'static str],
}

impl ResourceNode {
    /// Merge already authorized shard answers using this resource's typed ordering.
    /// The caller must authorize the source and supply complete candidate prefixes.
    pub fn merge_global(
        &self,
        ring: TrustRing,
        query: &WireQuery,
        limits: WireLimits,
        partials: Vec<WireResponse>,
    ) -> Result<WireResponse, WireError> {
        let merge = self.merge.ok_or(WireError::UnsupportedOperation {
            operation: "global merge without a typed schema",
            delivery: linqr_wire::WireDelivery::Answer,
        })?;
        merge(ring, query, limits, partials)
    }

    pub const fn keyed_watch(&self) -> bool {
        matches!(self.watch,Some(w) if w.keyed)
    }
    pub(crate) const fn watch(mut self, watch: WatchContract) -> Self {
        self.watch = Some(watch);
        use PolicyVerb::*;
        self.verbs = match self.verbs {
            [Read] => &[Read, Stream],
            [Read, Write] => &[Read, Stream, Write],
            _ => self.verbs,
        };
        self
    }
    pub(crate) const fn native(mut self) -> Self {
        self.provider.require_explicit_provider = true;
        self
    }
    pub(crate) const fn inherit(mut self, source: &'static str) -> Self {
        self.provider.inherits_from = Some(source);
        self.native()
    }
    pub(crate) const fn feature(mut self, feature: &'static str) -> Self {
        self.provider.required_feature = Some(feature);
        self
    }
    pub(crate) const fn setup(mut self, items: &'static [&'static str]) -> Self {
        self.provider.setup_items = items;
        self
    }
    pub(crate) const fn key(mut self, key: &'static str) -> Self {
        self.presentation.key_column = key;
        self
    }
    pub(crate) const fn columns(mut self, cols: &'static [&'static str]) -> Self {
        self.presentation.default_columns = cols;
        self
    }
    pub(crate) const fn next(mut self, cmds: &'static [&'static str]) -> Self {
        self.presentation.next_cmds = cmds;
        self
    }
    pub(crate) const fn ops(mut self, ops: &'static [OperationSpec]) -> Self {
        self.ops = ops;
        self
    }
    pub(crate) const fn admin(mut self) -> Self {
        self.elevation = ElevationHint::MachineAdmin;
        self
    }
    pub(crate) const fn params(mut self, params: &'static [StaticParam]) -> Self {
        self.params = params;
        self
    }
    pub(crate) const fn with_fields(mut self, info: fn(&str) -> (bool, &'static str)) -> Self {
        self.field_info = info;
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MonikerSpec {
    pub alias: &'static str,
    pub canonical_prefix: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct ContextModule {
    pub bindings: &'static [ActionBinding],
    pub name: &'static str,
    pub nodes: &'static [ResourceNode],
    pub monikers: &'static [MonikerSpec],
}

pub(crate) const fn moniker(alias: &'static str, canonical_prefix: &'static str) -> MonikerSpec {
    MonikerSpec {
        alias,
        canonical_prefix,
    }
}

/// A context selects a ceiling explicitly. Unsupported operations stay off.
pub(crate) enum Access {
    Shared,
    Privileged,
    Private,
    Clipboard,
}

type Describe = fn(
    ResourcePath,
    TrustRing,
    &crate::CapabilityPolicy,
    linqr_wire::WireLimits,
) -> serde_json::Value;
type Merge =
    fn(TrustRing, &WireQuery, WireLimits, Vec<WireResponse>) -> Result<WireResponse, WireError>;

pub(crate) struct Binding {
    schema: fn() -> &'static Schema,
    describe: Describe,
    merge: Merge,
    keys: &'static [&'static str],
}
impl Binding {
    pub(crate) const fn identity(mut self, keys: &'static [&'static str]) -> Self {
        self.keys = keys;
        self
    }
}

/// Keep the schema and the permit-backed LinqR tool tied to the same row type.
pub(crate) const fn bind<T: linqr::entity::Queryable>() -> Binding {
    Binding {
        schema: T::schema,
        describe: permitted_description::<T>,
        merge: merge_typed_responses::<T>,
        keys: &[],
    }
}

fn merge_typed_responses<T: linqr::entity::Queryable>(
    ring: TrustRing,
    query: &WireQuery,
    limits: WireLimits,
    partials: Vec<WireResponse>,
) -> Result<WireResponse, WireError> {
    crate::permits::permit_for_authorized_source::<T>(ring)
        .answers(limits)
        .compile(query)?
        .merge(partials)
}

fn permitted_description<T: linqr::entity::Queryable>(
    path: ResourcePath,
    ring: TrustRing,
    _policy: &crate::CapabilityPolicy,
    limits: linqr_wire::WireLimits,
) -> serde_json::Value {
    crate::permits::permit_for_authorized_source::<T>(ring)
        .answers(limits)
        .describe_tool(path.name())
}

pub(crate) const fn node(
    path: &'static str,
    shape: Shape,
    verbs: &'static [PolicyVerb],
    value_type: &'static str,
    access: Access,
    binding: Option<Binding>,
    summary: &'static str,
) -> ResourceNode {
    use PolicyVerb::{Read, Run, Stream, Write};
    use TrustRing::{Local, Mesh, Off};
    let sensitivity = match (&access, shape) {
        (Access::Private | Access::Clipboard, _) => NamespaceSensitivity::Secret,
        (Access::Privileged, _) | (_, Shape::Action) => NamespaceSensitivity::Privileged,
        (_, Shape::Control) => NamespaceSensitivity::Control,
        _ => NamespaceSensitivity::Public,
    };
    let read = match access {
        Access::Shared | Access::Privileged => Mesh,
        _ => Local,
    };
    let stream = match access {
        Access::Clipboard => Off,
        _ => read,
    };
    let (r, s, w, x) = match verbs {
        [Run] => (Off, Off, Off, Local),
        [Stream] => (Off, stream, Off, Off),
        [Read, Write] => (read, stream, Local, Off),
        [Read] => (read, stream, Off, Off),
        _ => panic!("invalid resource verb set"),
    };
    ResourceNode {
        path,
        shape,
        value_type,
        verbs,
        sensitivity,
        summary,
        watch: None,
        provider: ProviderContract {
            inherits_from: None,
            required_feature: None,
            setup_items: &[],
            require_explicit_provider: false,
        },
        presentation: PresentationHint {
            key_column: "id",
            default_columns: &[],
            next_cmds: &[],
        },
        params: &[],
        ops: &[],
        elevation: ElevationHint::None,
        field_info: |_| (false, ""),
        identity_columns: match binding {
            Some(Binding { keys, .. }) => keys,
            None => &[],
        },
        schema: match binding {
            Some(Binding { schema, .. }) => Some(schema),
            None => None,
        },
        describe: match binding {
            Some(Binding { describe, .. }) => Some(describe),
            None => None,
        },
        merge: match binding {
            Some(Binding { merge, .. }) => Some(merge),
            None => None,
        },
        default_policy: NamespaceRule {
            read: Some(r),
            stream: Some(s),
            write: Some(w),
            run: Some(x),
        },
    }
}

/// A validated, selector-free identity. Instance keys stay in NamespacePath.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourcePath(&'static str);

impl ResourcePath {
    pub const HOST: Self = Self("system.host");
    pub const HOST_CARD: Self = Self("system.host.card");
    pub const PEER_INVENTORY: Self = Self("system.peer.inventory");
    pub const HOST_AUDIT: Self = Self("system.host.audit");
    pub const CAPABILITY_INVENTORY: Self = Self("system.capability.inventory");
    pub const COMPUTE_MEMORY_INVENTORY: Self = Self("system.compute.memory.inventory");
    pub const STORAGE_VOLUME_INVENTORY: Self = Self("system.storage.volume.inventory");
    pub const DEVICE_INVENTORY: Self = Self("system.device.inventory");
    pub const SERVICE_INVENTORY: Self = Self("system.service.inventory");
    pub const PROCESS_INVENTORY: Self = Self("system.process.inventory");
    pub const NETWORK_SOCKET_INVENTORY: Self = Self("system.network.socket.inventory");
    pub const METRIC_INVENTORY: Self = Self("system.metric.inventory");

    pub fn resolve(name: &str) -> Option<Self> {
        Catalog::resolve_path(name).map(|n| Self(n.path))
    }
    pub const fn name(self) -> &'static str {
        self.0
    }
    pub fn node(self) -> &'static ResourceNode {
        Catalog::lookup(self.0).expect("resource identities belong to the catalog")
    }
    pub fn all() -> impl Iterator<Item = Self> {
        Catalog::nodes().map(|n| Self(n.path))
    }
}

pub struct Catalog;

impl Catalog {
    pub const MODULES: &'static [ContextModule] = &[
        context::host::MODULE,
        context::compute::MODULE,
        context::storage::MODULE,
        context::device::MODULE,
        context::runtime::MODULE,
        context::network::MODULE,
        context::power::MODULE,
        context::packages::MODULE,
        context::desktop::MODULE,
        context::meta::MODULE,
    ];
    pub const SCOPES: &'static [&'static str] = &["this", "fleet"];
    pub const VERBS: &'static [&'static str] = &[
        "get",
        "set",
        "do",
        "plan",
        "watch",
        "describe",
        "ask",
        "help",
        "snapshot",
        "diff",
        "explain",
        "setup",
        "serve",
        "launch",
        "install",
        "uninstall",
        "logs",
        "history",
        "mcp",
        "read",
        "write",
        "stream",
    ];

    pub fn owner(node: &ResourceNode) -> &'static ContextModule {
        Self::MODULES
            .iter()
            .find(|m| m.nodes.iter().any(|n| n.path == node.path))
            .expect("registered node")
    }

    pub fn bindings() -> impl Iterator<Item = &'static ActionBinding> {
        Self::MODULES.iter().flat_map(|m| m.bindings)
    }
    pub fn binding(
        subject: &str,
        cardinality: TargetCardinality,
        verb: &str,
    ) -> Option<&'static ActionBinding> {
        Self::bindings()
            .find(|b| b.subject == subject && b.cardinality == cardinality && b.verb == verb)
    }
    pub fn nodes() -> impl Iterator<Item = &'static ResourceNode> {
        Self::MODULES.iter().flat_map(|module| module.nodes)
    }

    pub fn lookup(canonical: &str) -> Option<&'static ResourceNode> {
        Self::nodes().find(|node| node.path == canonical)
    }

    /// Resolve a declared resource path (including keyed templates like `service/k.start`).
    /// Item selectors are data and are parsed separately from the resource name.
    pub fn resolve_path(path: &str) -> Option<&'static ResourceNode> {
        if path.starts_with("system.") {
            return Self::lookup(path);
        }
        let head = path.split(['.', '/']).next()?;
        if let Some(m) = Self::MODULES
            .iter()
            .flat_map(|c| c.monikers)
            .find(|m| m.alias == head)
        {
            let suffix = &path[head.len()..];
            return Self::nodes().find(|n| n.path.strip_prefix(m.canonical_prefix) == Some(suffix));
        }
        Self::nodes().find(|n| n.path.strip_prefix("system.") == Some(path))
    }

    /// Resolve keyed selectors without interpreting instance data as path segments.
    pub fn target(path: &crate::NamespacePath) -> Option<&'static ResourceNode> {
        let Some(root) = path.collection.as_deref() else {
            return Self::lookup(&path.canonical);
        };
        let Some(m) = path.member.as_deref() else {
            return Self::lookup(&format!("{root}.inventory"));
        };
        if let Some(n) = Self::lookup(&format!("{root}/k.{m}")) {
            return Some(n);
        }
        let addressable = match root {
            "system.audio.recording" | "system.audio.playback" => {
                matches!(m, "active" | "volume" | "muted" | "samples" | "spectrum")
            }
            "system.power.battery" => !matches!(m, "inventory" | "supported" | "count"),
            "system.session" => matches!(m, "uptime" | "locked"),
            "system.display" => matches!(m, "width" | "height" | "capture" | "preview"),
            "system.console" => m == "screen",
            _ => false,
        };
        addressable
            .then(|| Self::lookup(&format!("{root}.{m}")))
            .flatten()
    }
    pub fn resolve(path: &crate::NamespacePath) -> Option<&'static ResourceNode> {
        Self::target(path).or_else(|| {
            let root = path.collection.as_deref()?;
            let field = path.member.as_deref()?;
            let list = Self::lookup(&format!("{root}.inventory"))?;
            (list.schema?().columns.iter().any(|c| c.path == [field])).then_some(list)
        })
    }

    pub const fn policy_key(node: &ResourceNode) -> &'static str {
        node.path
    }

    /// Call only when resolution failed. Suggestions are never parsed as input.
    pub fn suggest_removed(token: &str) -> Option<&'static str> {
        let token = token.strip_prefix("system.").unwrap_or(token);
        if token.starts_with("lan/") {
            return Some("fleet/<target> (or fleet/all)");
        }
        REMOVED
            .iter()
            .find(|(old, _)| {
                *old == token || *old == token.split(['.', '/', '[']).next().unwrap_or_default()
            })
            .map(|(_, hint)| *hint)
    }
}

const REMOVED: &[(&str, &str)] = &[
    ("services", "service.inventory (or service for the summary)"),
    ("processes", "process.inventory"),
    ("devices", "device.inventory"),
    ("sockets", "socket.inventory"),
    ("batteries", "battery.inventory"),
    ("thermals", "thermal.readings"),
    ("conditions", "condition.inventory"),
    ("packages", "package.inventory"),
    ("lan", "fleet/all"),
    ("volume", "storage.volume"),
    ("ps", "process.inventory"),
    ("ram", "memory.inventory where medium=dram"),
    ("vram", "memory.inventory where medium=vram"),
    ("caps", "capability.inventory"),
    ("ns", "capability.inventory"),
    ("screen", "display"),
    ("clip", "clipboard"),
    ("time", "clock"),
    ("net", "network.socket"),
    ("pkg", "package"),
    ("tty", "console"),
    ("wtf", "doctor"),
    ("system", "host"),
    ("sysinfo", "host"),
    ("spec", "card"),
    ("cards", "peer.inventory"),
    ("peers", "peer.inventory"),
    ("nodes", "peer.inventory"),
    ("anomalies", "doctor"),
    ("health", "doctor"),
    ("audit", "doctor"),
    ("capabilities", "capability.inventory"),
    ("mem", "memory.inventory"),
    ("pools", "memory.inventory"),
    ("memory_pools", "memory.inventory"),
    ("disk", "storage.volume.inventory"),
    ("disks", "storage.volume.inventory"),
    ("volumes", "storage.volume.inventory"),
    ("fs", "storage.volume.inventory"),
    ("dev", "device.inventory"),
    ("hardware", "device.inventory"),
    ("hw", "device.inventory"),
    ("pci", "device.inventory"),
    ("usb", "device.inventory"),
    ("gpus", "device.inventory"),
    ("svc", "service.inventory"),
    ("daemon", "service.inventory"),
    ("daemons", "service.inventory"),
    ("scm", "service.inventory"),
    ("proc", "process.inventory"),
    ("procs", "process.inventory"),
    ("tasks", "process.inventory"),
    ("ports", "socket.inventory"),
    ("port", "socket.inventory"),
    ("listeners", "socket.inventory"),
    ("metrics", "metric.inventory"),
    ("signals", "metric.inventory"),
    ("telemetry", "metric.inventory"),
    ("load", "metric.inventory"),
    ("displays", "display"),
    ("screens", "display"),
    ("sessions", "session.inventory"),
    ("event", "events"),
    ("audio.volume", "playback.volume"),
    ("audio.spectrum", "playback.spectrum"),
    ("display.monitors", "display.inventory"),
    ("audio.devices", "audio.inventory"),
    ("clipboard.mime", "clipboard.formats"),
];

// Keep declaration errors visible even in builds that do not run tests.
pub(crate) const fn same(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a.as_bytes()[i] != b.as_bytes()[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn head(path: &str) -> &str {
    let (system, tail) = path.split_at(7);
    assert!(same(system, "system.") && !tail.is_empty());
    let mut i = 0;
    while i < tail.len() && !matches!(tail.as_bytes()[i], b'.' | b'/') {
        i += 1;
    }
    assert!(i > 0);
    tail.split_at(i).0
}

const fn reserved(word: &str) -> bool {
    let mut i = 0;
    while i < Catalog::VERBS.len() {
        if same(word, Catalog::VERBS[i]) {
            return true;
        }
        i += 1;
    }
    i = 0;
    while i < Catalog::SCOPES.len() {
        if same(word, Catalog::SCOPES[i]) {
            return true;
        }
        i += 1;
    }
    i = 0;
    while i < REMOVED.len() {
        if same(word, REMOVED[i].0) {
            return true;
        }
        i += 1;
    }
    false
}

// Queryable::schema() is runtime-built. Tie selectable names to generated
// LinqR field constants and real row members at the schema declaration site.
macro_rules! selectable {
    ($ty:ty, $($column:ident => $field:ident),+) => {{
        $(let _ = <$ty>::$field;
          let _ = |row: &$ty| { let _ = &row.$column; };)+
        crate::catalog::bind::<$ty>().identity(&[$(stringify!($column)),+])
    }};
}
pub(crate) use selectable;

const fn declared(nodes: &'static [ResourceNode], path: &str) -> &'static ResourceNode {
    let mut rest = nodes;
    while let [n, tail @ ..] = rest {
        if same(n.path, path) {
            return n;
        }
        rest = tail;
    }
    panic!("action or subject outside owning context")
}
const fn check_actions(module: &ContextModule) {
    let mut actions = module.bindings;
    while let [b, tail @ ..] = actions {
        let subject = declared(module.nodes, b.subject);
        let action = declared(module.nodes, b.action);
        assert!(matches!(action.shape, Shape::Action) && matches!(action.verbs, [PolicyVerb::Run]));
        if matches!(b.cardinality, TargetCardinality::Selection) {
            assert!(
                subject.schema.is_some() && b.selection.is_some() && !b.identity_columns.is_empty()
            );
            assert!(b.identity_columns.len() == subject.identity_columns.len());
            let mut i = 0;
            while i < b.identity_columns.len() {
                assert!(same(b.identity_columns[i], subject.identity_columns[i]));
                i += 1;
            }
        } else {
            assert!(b.selection.is_none() && matches!(b.strategy, ExecutionStrategy::Direct));
        }
        let mut others = tail;
        while let [o, more @ ..] = others {
            assert!(
                !(same(b.subject, o.subject)
                    && b.cardinality as u8 == o.cardinality as u8
                    && same(b.verb, o.verb))
            );
            others = more;
        }
        actions = tail;
    }
    let mut nodes = module.nodes;
    while let [n, tail @ ..] = nodes {
        if matches!(n.shape, Shape::Action) {
            let mut found = false;
            let mut entries = module.bindings;
            while let [b, more @ ..] = entries {
                if same(n.path, b.action) {
                    found = true;
                    break;
                }
                entries = more;
            }
            assert!(found, "unbound action");
        }
        nodes = tail;
    }
}

const _: () = {
    let modules = Catalog::MODULES;
    let mut count = 0;
    let mut scopes = Catalog::SCOPES;
    while let [scope, tail @ ..] = scopes {
        let mut verbs = Catalog::VERBS;
        while let [verb, more @ ..] = verbs {
            assert!(!same(scope, verb));
            verbs = more;
        }
        scopes = tail;
    }
    let mut rest = modules;
    while let [module, others @ ..] = rest {
        check_actions(module);
        let mut nodes = module.nodes;
        while let [node, tail @ ..] = nodes {
            let root = head(node.path);
            assert!(!reserved(root));
            let mut peers = tail;
            while let [peer, more @ ..] = peers {
                assert!(!same(node.path, peer.path));
                peers = more;
            }
            let mut later = others;
            while let [other, more @ ..] = later {
                let mut siblings = other.nodes;
                while let [sibling, next @ ..] = siblings {
                    assert!(!same(node.path, sibling.path));
                    siblings = next;
                }
                later = more;
            }
            nodes = tail;
        }
        let mut aliases = module.monikers;
        while let [alias, tail @ ..] = aliases {
            assert!(!reserved(alias.alias));
            let mut found = false;
            let mut matches = 0;
            let mut all = modules;
            while let [context, more @ ..] = all {
                let mut nodes = context.nodes;
                while let [node, next @ ..] = nodes {
                    let root = head(node.path);
                    assert!(!same(root, alias.alias));
                    if same(node.path, alias.canonical_prefix) {
                        assert!(
                            same(context.name, module.name) && node.path.len() > 7 + root.len()
                        );
                        found = true;
                    }
                    nodes = next;
                }
                let mut peers = context.monikers;
                while let [peer, next @ ..] = peers {
                    if same(peer.alias, alias.alias)
                        || same(peer.canonical_prefix, alias.canonical_prefix)
                    {
                        matches += 1;
                    }
                    peers = next;
                }
                all = more;
            }
            assert!(found && matches == 1);
            count += 1;
            aliases = tail;
        }
        rest = others;
    }
    assert!(count == 12);
};

#[test]
fn catalog_identity_columns_match_wire_schemas() {
    for b in Catalog::bindings() {
        let subject = Catalog::lookup(b.subject).unwrap();
        for key in b.identity_columns {
            assert!(
                subject.schema.unwrap()()
                    .columns
                    .iter()
                    .any(|c| c.path == [*key]),
                "{} {key}",
                b.subject
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn canonical_resources_have_one_owner() {
        assert_eq!(Catalog::MODULES.len(), 10);
        let mut paths = HashSet::new();
        for node in Catalog::nodes() {
            assert!(paths.insert(node.path), "{}", node.path);
            assert_eq!(Catalog::policy_key(node), node.path);
            for spelling in [node.path, node.path.strip_prefix("system.").unwrap()] {
                assert_eq!(Catalog::resolve_path(spelling).unwrap().path, node.path);
            }
            if matches!(node.shape, Shape::Inventory | Shape::Table) {
                node.schema
                    .unwrap_or_else(|| panic!("missing schema on {}", node.path))();
            }
        }
    }

    #[test]
    fn names_are_disjoint_and_nested_monikers_expand_exactly_once() {
        let mut names: HashSet<_> = Catalog::nodes().map(|n| head(n.path)).collect();
        for &reserved in Catalog::VERBS.iter().chain(Catalog::SCOPES) {
            assert!(names.insert(reserved), "{reserved}");
        }
        let mut expected = HashSet::from([
            "updates",
            "suggestions",
            "hostname",
            "card",
            "doctor",
            "cpu",
            "gpu",
            "memory",
            "socket",
            "playback",
            "recording",
            "battery",
        ]);
        let mut targets = HashSet::new();
        for m in Catalog::MODULES.iter().flat_map(|c| c.monikers) {
            assert!(
                names.insert(m.alias)
                    && expected.remove(m.alias)
                    && targets.insert(m.canonical_prefix)
            );
            assert!(Catalog::lookup(m.canonical_prefix).is_some());
            assert!(Catalog::resolve_path(&format!("system.{}", m.alias)).is_none());
            for n in Catalog::nodes() {
                if let Some(suffix) = n.path.strip_prefix(m.canonical_prefix) {
                    let short = format!("{}{suffix}", m.alias);
                    let canonical = Catalog::resolve_path(&short).unwrap().path;
                    assert_eq!(canonical, n.path);
                    assert_eq!(Catalog::resolve_path(canonical).unwrap().path, canonical);
                }
            }
        }
        assert!(expected.is_empty());
    }

    #[test]
    fn hints_are_never_syntax() {
        assert!(REMOVED.len() >= 50);
        for &(old, hint) in REMOVED {
            assert_eq!(Catalog::suggest_removed(old), Some(hint));
            assert!(Catalog::resolve_path(old).is_none());
            assert!(Catalog::resolve_path(&format!("system.{old}")).is_none());
        }
        for invalid in [
            "lan/all",
            "volume.inventory",
            "batteries.inventory",
            "cpufoo",
            "storage.volumes",
            "service.",
            "",
            "system.system.host",
        ] {
            assert!(Catalog::resolve_path(invalid).is_none(), "{invalid}");
        }
        assert_eq!(Catalog::resolve_path("service").unwrap().shape, Shape::Root);
        assert_eq!(
            Catalog::resolve_path("storage.volume.inventory")
                .unwrap()
                .shape,
            Shape::Inventory
        );
        assert_eq!(
            Catalog::resolve_path("playback.volume").unwrap().shape,
            Shape::Control
        );
    }

    #[test]
    fn private_sources_keep_local_ceilings() {
        for path in [
            "display.capture",
            "display.preview",
            "audio",
            "recording",
            "recording.inventory",
            "recording.samples",
            "playback.samples",
            "console.screen",
        ] {
            let node = Catalog::resolve_path(path).unwrap();
            assert_eq!(node.default_policy.stream, Some(TrustRing::Local));
        }
        for path in ["clipboard", "clipboard.content", "clipboard.formats"] {
            let node = Catalog::resolve_path(path).unwrap();
            assert_eq!(node.default_policy.read, Some(TrustRing::Local));
            assert_eq!(node.default_policy.stream, Some(TrustRing::Off));
        }
    }
}
#[test]
fn catalog_matches_reviewed_paths() {
    let doc = include_str!("../../../docs/namespaces/MANIFEST.md");
    let rows: Vec<_> = doc
        .lines()
        .filter_map(|l| l.strip_prefix("| `system."))
        .map(|s| s.split('`').next().unwrap())
        .collect();
    assert_eq!(rows.len(), Catalog::nodes().count());
    let mut names = std::collections::HashSet::new();
    for node in Catalog::nodes() {
        assert!(names.insert(node.path));
        assert!(
            rows.contains(&&node.path["system.".len()..]),
            "{}",
            node.path
        );
        let path = crate::NamespacePath::parse(node.path).unwrap();
        assert_eq!(Catalog::resolve(&path).unwrap().path, node.path);
    }
}
