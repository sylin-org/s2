//! Execution of the normalized catalog. Provider dispatch never reparses user commands.
use super::*;
use crate::resource_models::{Battery, Cpu, Endpoint, InventorySummary};
use s2_spec::manifest::{self, Shape};
use serde_json::json;

pub(crate) fn codec_entity(entity: &str) -> &str {
    if CanonicalDomain::parse(entity).is_some() {
        return entity;
    }
    NamespacePath::parse(entity)
        .ok()
        .and_then(|path| manifest::resolve(&path))
        .and_then(|n| schema(n.path))
        .map_or(entity, |(key, _)| key)
}

pub(crate) fn core(path: &str) -> Option<CanonicalDomain> {
    let n = manifest::lookup(path)?;
    if n.shape != Shape::Inventory || n.path == "system.compute.gpu.inventory" {
        return None;
    }
    CanonicalDomain::parse(n.provider.strip_prefix("system.telemetry.")?)
}

pub(crate) fn schema(path: &str) -> Option<(&'static str, &'static Schema)> {
    let n = manifest::lookup(path)?;
    if let Some(d) = core(path) {
        return Some((d.name(), schema_for_domain(d)?));
    }
    let t = match path {
        "system.power.battery" | "system.power.battery.inventory" => Battery::schema(),
        "system.audio.recording" | "system.audio.playback" => Endpoint::schema(),
        "system.compute.cpu" => Cpu::schema(),
        "system.compute.gpu.inventory" => {
            return Some(("devices", s2_spec::DeviceRecord::schema()));
        }
        "system.session.inventory" => s2_spec::SessionEntry::schema(),
        "system.package.manager.inventory" => s2_spec::PackageManagerInfo::schema(),
        "system.power.wake_on_lan.inventory" => s2_spec::WolNicInfo::schema(),
        "system.power.wake_on_lan.cache" => s2_spec::WolCacheEntry::schema(),
        "system.device/k.exports" => return Some(("exports", s2_spec::DeviceExport::schema())),
        "system.service/k.dependencies" => {
            return Some(("dependencies", s2_spec::ServiceDependency::schema()));
        }
        "system.power" => crate::resource_models::Power::schema(),
        _ if matches!(n.shape, Shape::Table | Shape::Inventory) => {
            return Some((n.provider, namespace_collection_schema(n.provider)?));
        }
        _ if n.shape == Shape::Root && manifest::lookup(&format!("{path}.inventory")).is_some() => {
            return Some(("resource_summary", InventorySummary::schema()));
        }
        _ => return None,
    };
    Some((n.path, t))
}

/// Resolve a field only when it is a declared column of the selected inventory.
fn member_inventory(path: &NamespacePath) -> Option<&'static manifest::Node> {
    let root = path.collection.as_ref()?;
    let member = path.member.as_deref()?;
    let inventory = manifest::lookup(&format!("{root}.inventory"))?;
    if root == BAT && matches!(member, "count" | "supported") {
        return None;
    }
    let (_, schema) = schema(inventory.path)?;
    schema
        .columns
        .iter()
        .any(|c| c.path.len() == 1 && c.path[0] == member)
        .then_some(inventory)
}

pub(crate) fn descriptors(providers: &[NamespaceDescriptor]) -> Vec<NamespaceDescriptor> {
    manifest::NODES
        .iter()
        .map(|n| {
            let p = providers.iter().find(|p| p.namespace == n.provider);
            let mut availability = p
                .map(|p| p.availability.clone())
                .unwrap_or_else(s2_spec::CapabilityAvailability::available);
            if p.is_none()
                && !n.provider.starts_with("system.telemetry.")
                && !matches!(
                    n.provider,
                    "system.services" | "system.clock.ntp" | "system.power.wol.cache"
                )
            {
                availability.implemented = false;
                availability.unavailable_reason = Some(format!("No provider for {}", n.path));
            }
            let kind = match n.shape {
                Shape::Root => NamespaceKind::Subtree,
                Shape::Inventory | Shape::Table => NamespaceKind::Collection,
                Shape::Stream => NamespaceKind::Stream,
                Shape::Action => NamespaceKind::Action,
                _ => NamespaceKind::Property,
            };
            let access = match n.shape {
                Shape::Control => NamespaceAccess::Rw,
                Shape::Action => NamespaceAccess::Exec,
                _ => NamespaceAccess::Ro,
            };
            let mut names: Vec<String> = s2_spec::TIER0_MONIKERS
                .iter()
                .filter_map(|(head, root)| {
                    let tail = n.path.strip_prefix(root)?;
                    (tail.is_empty() || tail.starts_with(['.', '/']))
                        .then(|| format!("{head}{tail}"))
                })
                .collect();
            names.sort_by_key(String::len);
            let example = format!(
                "s2 {}{}",
                match n.shape {
                    Shape::Stream => "watch ",
                    Shape::Action => "describe ",
                    _ => "",
                },
                names.first().map(String::as_str).unwrap_or(n.path)
            );
            NamespaceDescriptor {
                namespace: n.path.into(),
                monikers: names.join(","),
                kind,
                access,
                sensitivity: if n.path.starts_with("system.audio.recording")
                    || n.path.ends_with(".samples")
                {
                    NamespaceSensitivity::Secret
                } else {
                    p.map(|p| p.sensitivity)
                        .unwrap_or(NamespaceSensitivity::Public)
                },
                exposure: String::new(),
                availability,
                value_type: if n.value.eq_ignore_ascii_case("ref") {
                    format!("ref({}.inventory)", n.path.rsplit_once('.').unwrap().0)
                } else {
                    n.value.into()
                },
                backend: p
                    .map(|p| p.backend.clone())
                    .unwrap_or_else(|| "s2/observation".into()),
                summary: match schema(n.path) {
                    Some((_, schema)) => format!(
                        "{} Query fields include {}.",
                        n.summary,
                        crate::linq_parser::valid_fields_hint(schema)
                    ),
                    None => n.summary.into(),
                },
                elevation_required: p.is_some_and(|p| p.elevation_required),
                example,
                params: if matches!(n.shape, Shape::Control | Shape::Action | Shape::Stream)
                    || n.path == n.provider
                {
                    p.map(|p| p.params.clone()).unwrap_or_default()
                } else {
                    vec![]
                },
                item_properties: if n.shape == Shape::Inventory {
                    p.map(|p| p.item_properties.clone()).unwrap_or_default()
                } else {
                    vec![]
                },
            }
        })
        .collect()
}

fn err(path: &NamespacePath, reason: &str) -> S2Error {
    S2Error::Query {
        domain: path.canonical.clone(),
        message: reason.into(),
        hint: format!("Use s2 describe {}", path.canonical),
    }
}
fn missing(path: &NamespacePath) -> S2Error {
    S2Error::NotFound {
        domain: path
            .collection
            .clone()
            .unwrap_or_else(|| path.canonical.clone()),
        id: path.item_key.clone().unwrap_or_default(),
    }
}
fn provider(name: &str) -> Result<NamespacePath, S2Error> {
    NamespacePath::parse(name).map_err(S2Error::Adapter)
}
fn value(path: &NamespacePath, v: Value) -> Result<S2Response, S2Error> {
    let node = manifest::resolve(path);
    let object = v.is_object();
    let value = match v {
        Value::Null => NamespaceValue::Null,
        Value::Bool(value) => NamespaceValue::Bool { value },
        Value::String(value) => NamespaceValue::String { value },
        Value::Number(n) if n.is_u64() => NamespaceValue::Integer {
            value: n.as_u64().unwrap(),
        },
        Value::Number(n) => NamespaceValue::Float {
            value: n
                .as_f64()
                .ok_or_else(|| err(path, "Invalid numeric observation"))?,
        },
        Value::Object(m) => NamespaceValue::Subtree {
            entries: m.into_iter().collect(),
        },
        Value::Array(a) => NamespaceValue::Subtree {
            entries: [("items".into(), Value::Array(a))].into_iter().collect(),
        },
    };
    Ok(S2Response::NamespaceRead(NamespaceReadReport {
        namespace: path.canonical.clone(),
        kind: if object {
            NamespaceKind::Subtree
        } else {
            NamespaceKind::Property
        },
        access: if node.is_some_and(|n| n.shape == Shape::Control) {
            NamespaceAccess::Rw
        } else {
            NamespaceAccess::Ro
        },
        sensitivity: if path.canonical.starts_with("system.audio.recording")
            || path.canonical.starts_with("system.clipboard")
            || path.canonical.starts_with("system.console")
        {
            NamespaceSensitivity::Secret
        } else {
            NamespaceSensitivity::Public
        },
        backend: node.map_or("s2/observation", |n| n.provider).into(),
        value,
    }))
}
fn retag(mut r: S2Response, path: &NamespacePath) -> S2Response {
    match &mut r {
        S2Response::NamespaceRead(v) => v.namespace.clone_from(&path.canonical),
        S2Response::NamespaceReceipt(v) => {
            v.namespace.clone_from(&path.canonical);
            if v.inspect_cmd.is_some() {
                v.inspect_cmd = Some(format!("s2 get {}", path.canonical));
            }
        }
        S2Response::QueryResult { domain, .. }
        | S2Response::ScalarCount { domain, .. }
        | S2Response::ScalarExists { domain, .. } => domain.clone_from(&path.canonical),
        _ => {}
    }
    r
}
fn rows<T: Queryable>(
    caller_ring: TrustRing,
    path: &NamespacePath,
    rs: &[T],
    q: Option<WireQuery>,
    details: bool,
) -> Result<S2Response, S2Error> {
    finish_typed_wire_query(
        caller_ring,
        &path.canonical,
        "Resource",
        T::schema(),
        rs,
        q.unwrap_or_default(),
        details,
    )
}
fn select_item(path: &NamespacePath, rs: &[Value]) -> Result<Value, S2Error> {
    let k = path.item_key.as_deref().ok_or_else(|| missing(path))?;
    let col = match path.collection.as_deref() {
        Some("system.capability") => "namespace",
        Some("system.package.manager") => "name",
        Some("system.power.wake_on_lan") => "interface",
        _ => "id",
    };
    let mut it = rs.iter().filter(|r| {
        r.get(col).is_some_and(|v| {
            v.as_str() == Some(k) || v.as_u64().is_some_and(|i| k == i.to_string())
        })
    });
    let v = it.next().ok_or_else(|| missing(path))?;
    if it.next().is_some() {
        return Err(err(path, "Ambiguous instance key"));
    }
    Ok(v.clone())
}
fn leaf(path: &NamespacePath, root: &str, mut v: Value) -> Result<S2Response, S2Error> {
    let member = path
        .member
        .as_deref()
        .or_else(|| path.canonical.strip_prefix(root)?.strip_prefix('.'));
    if let Some(m) = member {
        v = v
            .get(m)
            .cloned()
            .ok_or_else(|| err(path, "Unknown resource property"))?;
    }
    value(path, v)
}
const BAT: &str = "system.power.battery";
const PLAY: &str = "system.audio.playback";
const REC: &str = "system.audio.recording";

impl S2Engine {
    /// Execute a structured read. Only registered resources can reach providers.
    pub fn execute_resource_query(
        &self,
        domain: &str,
        wire: WireQuery,
        key: Option<&str>,
        details: bool,
        ring: TrustRing,
        read_only: bool,
    ) -> Result<S2Response, S2Error> {
        let mut path = provider(domain)?;
        if let Some(id) = key {
            let root = path
                .canonical
                .strip_suffix(".inventory")
                .unwrap_or(&path.canonical);
            if path.item_key.is_some()
                || manifest::lookup(&format!("{root}.inventory")).is_none()
                || id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            {
                return Err(err(&path, "Expected a single inventory key"));
            }
            path = provider(&format!("{root}[{id}]"))?;
        }
        let node = manifest::resolve(&path)
            .or_else(|| member_inventory(&path))
            .ok_or_else(|| err(&path, "Unknown resource"))?;
        self.check_policy(&path.canonical, PolicyVerb::Read, ring, read_only)?;
        if matches!(
            node.path,
            "system.capability.inventory" | "system.capability"
        ) {
            return self.catalog_read(&path, wire, details, ring, read_only);
        }
        let q = if wire == WireQuery::default()
            && (node.shape != Shape::Root || schema(node.path).is_none())
        {
            None
        } else if path.item_key.is_none() && schema(node.path).is_some()
            || node.shape == Shape::Table
        {
            Some(wire)
        } else {
            return Err(err(&path, "This read does not accept a query"));
        };
        self.for_caller(ring, read_only)
            .execute_namespace_get(&path, None, q, details, None, None)
    }

    pub fn catalog_read(
        &self,
        path: &NamespacePath,
        q: WireQuery,
        details: bool,
        ring: TrustRing,
        read_only: bool,
    ) -> Result<S2Response, S2Error> {
        if path.canonical == "system.capability" {
            if q != WireQuery::default() {
                return rows(
                    ring,
                    path,
                    &[InventorySummary {
                        count: manifest::NODES.len() as u64,
                    }],
                    Some(q),
                    details,
                );
            }
            let S2Response::QueryResult { rows, .. } =
                self.catalog_for_caller(q, details, ring, read_only)?
            else {
                return Err(missing(path));
            };
            return value(
                path,
                json!({"revision":s2_spec::RESOURCE_QUERY_PROTOCOL_VERSION,"count":rows.len(),"inventory":rows}),
            );
        }
        if path.item_key.is_none() {
            return self.catalog_for_caller(q, details, ring, read_only);
        }
        if q != WireQuery::default() {
            return Err(err(path, "Expected a single inventory key"));
        }
        let S2Response::QueryResult { rows, .. } =
            self.catalog_for_caller(q, details, ring, read_only)?
        else {
            return Err(missing(path));
        };
        leaf(path, "system.capability", select_item(path, &rows)?)
    }

    pub fn catalog_for_caller(
        &self,
        q: WireQuery,
        details: bool,
        ring: TrustRing,
        read_only: bool,
    ) -> Result<S2Response, S2Error> {
        let (records, _) = self.catalog_sample(details, ring, read_only);
        rows(
            ring,
            &provider("system.capability.inventory")?,
            &records,
            Some(q),
            details,
        )
    }

    pub(super) fn catalog_sample(
        &self,
        details: bool,
        ring: TrustRing,
        read_only: bool,
    ) -> (Vec<s2_spec::NamespaceCapabilityRow>, Option<s2_spec::PowerTelemetry>) {
        let nodes = descriptors(&self.adapter.namespace_capabilities());
        let mut nodes = reconcile_namespace_descriptors(
            nodes,
            &self.policy(),
            self.setup_check(None).ok().as_ref(),
            ring,
            read_only,
        );
        self.observations.decorate(&mut nodes);
        let power = details.then(|| self.inventory_evidence(&mut nodes, ring, read_only)).flatten();
        let mut records: Vec<_> = nodes
            .iter()
            .map(NamespaceDescriptor::to_capability_row)
            .collect();
        // Optional enhancements are scoped to both resources and kept separate from failures.
        if details
            && self
                .check_policy(
                    "system.package.suggestion.inventory",
                    PolicyVerb::Read,
                    ring,
                    read_only,
                )
                .is_ok()
            && let Ok(suggestions) = self.adapter.package_suggestions()
        {
            for r in &mut records {
                if !r.caller_permitted
                    || !r.implemented
                    || self
                        .check_policy(&r.namespace, PolicyVerb::Read, ring, read_only)
                        .is_err()
                {
                    continue;
                }
                let mut ids: Vec<_> = suggestions
                    .iter()
                    .filter(|s| crate::gaps::target(s) == r.namespace)
                    .map(|s| s.id.as_str())
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                if !ids.is_empty() {
                    r.suggestion_ids = Some(ids.join(","));
                }
            }
        }
        (records, power)
    }

    fn battery_read(
        &self,
        path: &NamespacePath,
        q: Option<WireQuery>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        let (t, packs) = self.adapter.power_snapshot()?;
        let summary = Battery::summary(&t, packs.as_deref());
        let packs = packs.or_else(|| (t.battery_present == Some(false)).then(Vec::new));
        let list = packs
            .as_ref()
            .map(|r| r.iter().map(Battery::pack).collect::<Vec<_>>());
        let inventory = || {
            list.as_deref()
                .ok_or_else(|| S2Error::CapabilityUnavailable {
                    namespace: path.canonical.clone(),
                    host: self.host_label(),
                    reason: "System pack enumeration unavailable".into(),
                    siblings: vec![BAT.into()],
                })
        };
        if let Some(k) = path.item_key.as_deref() {
            let mut found = inventory()?.iter().filter(|r| r.id.as_deref() == Some(k));
            let p = found
                .next()
                .filter(|_| found.next().is_none())
                .ok_or_else(|| missing(path))?;
            return leaf(path, BAT, json!(p));
        }
        let key = path
            .canonical
            .strip_prefix(BAT)
            .unwrap_or_default()
            .trim_start_matches('.');
        let mut data = json!(summary);
        data.as_object_mut().unwrap().remove("id");
        let complete = packs
            .as_ref()
            .is_some_and(|p| t.battery_count == Some(p.len() as u64));
        let (basis, confidence) = match key {
            "supported" => (t.support_basis(), t.support_confidence()),
            "present" | "" => match t.battery_present {
                Some(true) => ("present", "high"),
                Some(false) => ("absent", "high"),
                None => ("unresolved", "unknown"),
            },
            "inventory" if !complete => ("incomplete", "unknown"),
            "inventory" => ("enumerated", "high"),
            _ if !data[key].is_null() => ("observed", "high"),
            _ if t.battery_present == Some(false) => ("inapplicable", "high"),
            _ => ("unavailable", "unknown"),
        };
        let source = if key == "supported" {
            evidence::support_source(&t)
        } else {
            &t.backend
        };
        let mut signal = evidence::signal(basis, source, confidence);
        if details
            && t.battery_present.is_none()
            && t.battery_bound_drivers == Some(1)
            && t.battery_firmware_nodes == Some(1)
            && matches!(key, "present" | "")
        {
            signal.last_known = self.adapter.last_battery_presence();
        }
        if details {
            crate::gaps::explain(&path.canonical, &mut signal, Some(&t));
        }
        let result = if key == "inventory" {
            rows(self.caller_ring, path, inventory()?, q, details)?
        } else if key.is_empty() && q.is_some() {
            rows(self.caller_ring, path, &[summary], q, details)?
        } else if details && !key.is_empty() {
            value(
                path,
                json!({"value":data[key],"reason":basis,"backend":t.backend,"complete":complete,
                "support_basis":t.support_basis(),"firmware_nodes":t.battery_firmware_nodes,"bound_drivers":t.battery_bound_drivers}),
            )?
        } else {
            data["inventory"] = json!(list);
            data["complete"] = json!(complete);
            leaf(path, BAT, data)?
        };
        Ok(self.annotate(path, result, details, Some(signal)))
    }

    fn audio_read(
        &self,
        path: &NamespacePath,
        root: &str,
        q: Option<WireQuery>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        let dir = if root == PLAY {
            AudioDirection::Playback
        } else {
            AudioDirection::Recording
        };
        let devices: Vec<_> = self
            .adapter
            .namespace_audio_devices()?
            .into_iter()
            .filter(|r| r.direction == dir)
            .collect();
        if let Some(id) = &path.item_key {
            let mut selected = devices.iter().filter(|d| d.id == *id);
            let item = selected
                .next()
                .filter(|_| selected.next().is_none())
                .ok_or_else(|| missing(path))?;
            let mut v = json!(item);
            v["active"] = Value::Null;
            return leaf(path, root, v);
        }
        if path.canonical.ends_with(".inventory") {
            return rows(self.caller_ring, path, &devices, q, details);
        }
        let summary = Endpoint::summary(&devices);
        if q.is_some() {
            return rows(self.caller_ring, path, &[summary], q, details);
        }
        let mut v = json!(summary);
        v["inventory"] = json!(devices);
        v["complete"] = json!(true);
        leaf(path, root, v)
    }

    pub(super) fn execute_namespace_get(
        &self,
        path: &NamespacePath,
        mime: Option<&str>,
        q: Option<WireQuery>,
        details: bool,
        capture: Option<DisplayCaptureOptions>,
        out: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let result = self.read_resource(path, mime, q, details, capture, out)?;
        if path.item_key.is_none()
            && (path.canonical == BAT
                || path.canonical.starts_with("system.power.battery.")
                || matches!(
                    path.canonical.as_str(),
                    "system.compute.gpu.acceleration" | "system.storage.drive.health"
                ))
        {
            return Ok(result);
        }
        Ok(self.annotate(path, result, details, None))
    }

    fn read_resource(
        &self,
        path: &NamespacePath,
        mime: Option<&str>,
        q: Option<WireQuery>,
        details: bool,
        capture: Option<DisplayCaptureOptions>,
        out: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        let Some(n) = manifest::resolve(path) else {
            if let Some(root) = path.collection.as_deref()
                && manifest::lookup(&format!("{root}.inventory")).is_some()
                && path.member.is_some()
            {
                if q.is_some() || member_inventory(path).is_none() {
                    return Err(err(path, "Unknown instance property"));
                }
                let mut parent = path.clone();
                parent.member = None;
                parent.canonical = path
                    .canonical
                    .rsplit_once('.')
                    .ok_or_else(|| missing(path))?
                    .0
                    .into();
                let r = self.execute_namespace_get(&parent, None, None, false, None, None)?;
                if let S2Response::NamespaceRead(NamespaceReadReport {
                    value: NamespaceValue::Subtree { entries },
                    ..
                }) = r
                {
                    return value(
                        path,
                        entries
                            .get(path.member.as_ref().unwrap())
                            .cloned()
                            .unwrap_or(Value::Null),
                    );
                }
                return Err(missing(path));
            }
            return self.provider_get(path, mime, q, details, capture, out);
        };
        if matches!(n.shape, Shape::Action | Shape::Stream) {
            return Err(err(path, "Requires run or watch"));
        }
        let name = n.path;
        if name == "system.clipboard" && mime.is_none() {
            let result = self.provider_get(
                &provider("system.clipboard.mime")?,
                None,
                None,
                true,
                None,
                None,
            )?;
            if let S2Response::QueryResult { rows, .. } = result {
                return value(path, json!({"formats":rows}));
            }
            return Err(err(path, "No clipboard format provider"));
        }
        if name == "system.capability" {
            return self.catalog_read(
                path,
                q.unwrap_or_default(),
                details,
                self.caller_ring,
                self.caller_read_only,
            );
        }
        if name == "system.capability.inventory" && path.item_key.is_none() {
            return self.catalog_for_caller(
                q.unwrap_or_default(),
                details,
                self.caller_ring,
                self.caller_read_only,
            );
        }
        if name.starts_with(BAT) {
            return self.battery_read(path, q, details);
        }
        if name.starts_with(PLAY) || name.starts_with(REC) {
            return self.audio_read(
                path,
                if name.starts_with(PLAY) { PLAY } else { REC },
                q,
                details,
            );
        }
        if let Some((key, preview)) = path.display_capture_target() {
            return self.execute_display_capture(path, key, preview, capture, out);
        }
        if name == "system.console.screen" {
            return self.execute_console_read(path, path.item_key.as_deref(), mime, out);
        }
        if path.item_key.is_some() && n.shape == Shape::Inventory {
            let r = self.execute_namespace_get(&provider(name)?, None, None, true, None, None)?;
            if let S2Response::QueryResult { rows, .. } = r {
                return value(path, select_item(path, &rows)?);
            }
            return Err(missing(path));
        }
        if let Some(d) = core(name) {
            return self
                .execute_wire_query_inner(d, q.unwrap_or_default(), None, None, details)
                .map(|r| retag(r, path));
        }
        match name {
            "system.audio.inventory" => {
                let mut d = self.adapter.namespace_audio_devices()?;
                for item in &mut d {
                    item.id = format!("{}:{}", item.direction.as_str(), item.id);
                }
                return rows(self.caller_ring, path, &d, q, details);
            }
            "system.compute.gpu.inventory" => {
                let mut d = self.adapter.devices()?.0;
                d.retain(|r| r.class == s2_spec::DeviceClass::gpu);
                return rows(self.caller_ring, path, &d, q, details);
            }
            "system.compute.gpu.acceleration" | "system.storage.drive.health" => {
                let cat = if name.contains("gpu") {
                    "acceleration"
                } else {
                    "storage"
                };
                let mut d = self.adapter.diagnostics()?;
                d.retain(|r| r.category == cat);
                let usable = d.iter().any(|r| {
                    r.value.is_some()
                        || r.state
                            .as_deref()
                            .is_some_and(|v| !matches!(v, "unknown" | "unavailable"))
                });
                let evidence = if !usable {
                    evidence::signal("unavailable", "diagnostics", "unknown")
                } else if cat == "acceleration" {
                    evidence::signal("driver_advertised", "diagnostics/profiles", "medium")
                } else {
                    evidence::signal("device_reported", "diagnostics/storage", "high")
                };
                let result = rows(self.caller_ring, path, &d, q, details)?;
                return Ok(self.annotate(path, result, details, Some(evidence)));
            }
            "system.service/k.dependencies" => {
                let mut d = self.adapter.service_dependencies()?;
                d.retain(|r| Some(&r.service_id) == path.item_key.as_ref());
                return rows(self.caller_ring, path, &d, q, details);
            }
            "system.device/k.exports" => {
                let mut d = self.adapter.devices()?.1;
                d.retain(|r| Some(&r.device_id) == path.item_key.as_ref());
                return rows(self.caller_ring, path, &d, q, details);
            }
            "system.session.inventory" => {
                return rows(
                    self.caller_ring,
                    path,
                    &self.adapter.session_overview()?.sessions,
                    q,
                    details,
                );
            }
            "system.package.manager.inventory" => {
                return rows(self.caller_ring, path, &self.adapter.package_managers()?, q, details);
            }
            "system.power.wake_on_lan.inventory" => {
                return rows(
                    self.caller_ring,
                    path,
                    &self.adapter.power_status()?.wol_nics,
                    q,
                    details,
                );
            }
            "system.power.wake_on_lan.cache" => {
                return rows(self.caller_ring, path, &self.wol_cache.list(), q, details);
            }
            "system.display.primary" | "system.display.width" | "system.display.height" => {
                let d = self.adapter.namespace_display_monitors()?;
                let m = if let Some(k) = &path.item_key {
                    Some(d.iter().find(|v| &v.id == k).ok_or_else(|| missing(path))?)
                } else {
                    let mut primary = d.iter().filter(|v| v.primary);
                    primary.next().filter(|_| primary.next().is_none())
                };
                return value(
                    path,
                    match name {
                        "system.display.primary" => json!(m.map(|m| &m.id)),
                        "system.display.width" => json!(m.map(|m| m.width)),
                        _ => json!(m.map(|m| m.height)),
                    },
                );
            }
            "system.host"
            | "system.host.uptime"
            | "system.compute.cpu"
            | "system.compute.cpu.usage"
            | "system.storage" => {
                let r = assemble_this_rollup(self.adapter.as_ref())?;
                return match name {
                    "system.host" => value(path, json!(r)),
                    "system.host.uptime" => value(path, json!(r.uptime_secs)),
                    "system.compute.cpu.usage" => value(path, json!(r.cpu_usage_ratio)),
                    "system.storage" => value(
                        path,
                        json!({"volumes":r.storage_volumes,"total_gb":r.storage_total_gb,"available_gb":r.storage_available_gb}),
                    ),
                    _ => {
                        let cpu = Cpu {
                            brand: r.cpu_brand,
                            physical_cores: r.physical_cores,
                            logical_cpus: r.logical_cpus,
                            usage: r.cpu_usage_ratio,
                        };
                        if q.is_some() {
                            rows(self.caller_ring, path, &[cpu], q, details)
                        } else {
                            value(path, json!(cpu))
                        }
                    }
                };
            }
            "system.host.card" => return self.execute_command(S2Command::Card),
            "system.host.audit" => return self.execute_command(S2Command::Doctor),
            "system.substrate.uptime" => {
                return value(path, json!(self.substrate_info().uptime_secs));
            }
            "system.session.uptime" | "system.session.locked" => {
                let s = self.adapter.session_overview()?;
                let entry = path
                    .item_key
                    .as_ref()
                    .map(|k| {
                        s.sessions
                            .iter()
                            .find(|r| &r.id == k)
                            .ok_or_else(|| missing(path))
                    })
                    .transpose()?;
                return value(
                    path,
                    if name.ends_with("uptime") {
                        json!(entry.map(|e| e.uptime_secs).or(s.uptime_secs))
                    } else {
                        json!(entry.map_or(s.locked, |e| e.locked))
                    },
                );
            }
            "system.clock.ntp" => {
                let mut fields = json!({});
                for k in ["synced", "server"] {
                    let child = provider(&format!("{name}.{k}"))?;
                    let r = self.adapter.namespace_get(&child, None)?;
                    fields[k] = json!(r.value)["value"].clone();
                }
                return value(path, fields);
            }
            "system.thermal" | "system.thermal.pressure" => {
                let signals = conditions::observe(self.adapter.as_ref());
                let pressure = signals.iter().find(|r| r.id == "thermal.pressure");
                return value(
                    path,
                    if name == "system.thermal" {
                        json!({"pressure":pressure.map(|r|&r.state),"evidence":pressure})
                    } else {
                        json!(pressure.map(|r| &r.state))
                    },
                );
            }
            "system.power" => {
                let (t, packs) = self.adapter.power_snapshot()?;
                let status = self.adapter.power_status()?;
                let summary = crate::resource_models::Power::new(&t, packs.as_deref(), &status);
                if q.is_some() {
                    return rows(self.caller_ring, path, &[summary], q, details);
                }
                let mut data = json!(status);
                data.as_object_mut()
                    .unwrap()
                    .extend(json!(summary).as_object().unwrap().clone());
                data["pending"] = data["pending_action"].clone();
                return value(path, data);
            }
            "system.power.reboot_required"
            | "system.power.reboot_reasons"
            | "system.power.pending"
            | "system.power.sleep.supported" => {
                let p = self.adapter.power_status()?;
                return value(
                    path,
                    match name {
                        "system.power.pending" => json!(p.pending_action),
                        "system.power.sleep.supported" => json!(p.supports_suspend),
                        "system.power.reboot_reasons" => json!(p.reboot_reasons),
                        _ => json!(p.reboot_required),
                    },
                );
            }
            _ if n.provider == "system.power.telemetry" && n.path != n.provider => {
                let t = self
                    .adapter
                    .power_telemetry()?
                    .into_iter()
                    .next()
                    .ok_or_else(|| err(path, "No power signal"))?;
                if name == "system.power.source" {
                    return value(path, json!(crate::resource_models::source(&t)));
                }
                let k = match name {
                    "system.power.external.online" => "external_online",
                    "system.power.sleep.states" => "sleep_states",
                    "system.power.sleep.available" => "suspend_available",
                    "system.power.hibernate.available" => "hibernate_available",
                    _ => name.trim_start_matches("system.power."),
                };
                return value(path, json!(t)[k].clone());
            }
            _ => {}
        }
        if n.shape == Shape::Root
            && let Some(list) = manifest::lookup(&format!("{name}.inventory"))
        {
            let r =
                self.execute_namespace_get(&provider(list.path)?, None, None, true, None, None)?;
            if let S2Response::QueryResult { rows: records, .. } = r {
                let count = records.len() as u64;
                if q.is_some() {
                    return rows(self.caller_ring, path, &[InventorySummary { count }], q, details);
                }
                let mut data = json!({"count":count,"inventory":records,"complete":true});
                let matching =
                    |field: &str, kind: &str| records.iter().filter(|r| r[field] == kind).count();
                match name {
                    "system.service" => data["running"] = json!(matching("status", "up")),
                    "system.network.socket" => {
                        data["listening"] = json!(matching("state", "listen"));
                        data["wildcard"] = json!(matching("exposure", "wildcard"));
                    }
                    "system.compute.memory" => {
                        for kind in ["dram", "vram", "shared_gpu", "commit"] {
                            data[kind] = json!(
                                records
                                    .iter()
                                    .filter(|r| r["medium"] == kind)
                                    .collect::<Vec<_>>()
                            );
                        }
                    }
                    "system.condition" => {
                        data["unknown"] = json!(matching("state", "unknown"));
                        for severity in ["info", "warning", "critical"] {
                            data[severity] = json!(matching("severity", severity));
                        }
                    }
                    "system.peer" => data["verified"] = json!(matching("trust", "verified")),
                    "system.metric" => {
                        data["units"] = json!(
                            records
                                .iter()
                                .filter_map(|r| r["unit"].as_str())
                                .collect::<std::collections::BTreeSet<_>>()
                        )
                    }
                    "system.console" => {
                        data["active"] = json!(
                            records
                                .iter()
                                .find(|r| r["active"] == true)
                                .map(|r| &r["id"])
                        )
                    }
                    _ => {}
                }
                if name == "system.audio" {
                    for role in ["playback", "recording"] {
                        data[role] =
                            json!(records.iter().filter(|r| r["direction"] == role).count());
                    }
                }
                if name == "system.session" {
                    let r = self.provider_get(path, None, None, false, None, None)?;
                    if let S2Response::NamespaceRead(NamespaceReadReport {
                        value: NamespaceValue::Subtree { entries },
                        ..
                    }) = r
                    {
                        data.as_object_mut().unwrap().extend(entries);
                    }
                }
                if name == "system.display" {
                    let mut selected = records.iter().filter(|r| r["primary"] == true);
                    let primary = selected.next().filter(|_| selected.next().is_none());
                    data["monitor_count"] = json!(count);
                    data["resolution"] =
                        json!(primary.map(|r| format!("{}x{}", r["width"], r["height"])));
                    data["preview_width"] = json!(320);
                    for key in ["id", "width", "height"] {
                        data[if key == "id" { "primary" } else { key }] =
                            primary.map_or(Value::Null, |m| m[key].clone());
                    }
                }
                return value(path, data);
            }
        }
        let target = provider(n.provider)?;
        self.provider_get(&target, mime, q, details, capture, out)
            .map(|r| retag(r, path))
    }

    pub(super) fn normalized_set(
        &self,
        path: &NamespacePath,
        args: &[String],
        blob: Option<(&str, &[u8])>,
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        let Some(n) = manifest::resolve(path) else {
            self.validate_namespace_ref_arg(path, args)?;
            return self
                .adapter
                .namespace_set(path, args, blob, dry)
                .map(S2Response::NamespaceReceipt);
        };
        if n.shape != Shape::Control && n.path != "system.clipboard" {
            return Err(err(path, "Property is not writable"));
        }
        let mut target = provider(n.provider)?;
        let mut bound = None;
        if n.path.starts_with(REC) || n.path.starts_with(PLAY) {
            let input = n.path.starts_with(REC);
            let direction = if input {
                AudioDirection::Recording
            } else {
                AudioDirection::Playback
            };
            let devices: Vec<_> = self
                .adapter
                .namespace_audio_devices()?
                .into_iter()
                .filter(|r| r.direction == direction)
                .collect();
            let is_default = n.path.ends_with(".default");
            let selected = if is_default {
                args.first().cloned()
            } else {
                path.item_key
                    .clone()
                    .or_else(|| Endpoint::summary(&devices).default)
            };
            let key = selected.ok_or_else(|| err(path, "No unambiguous endpoint"))?;
            if devices.iter().filter(|r| r.id == key).count() != 1 {
                return Err(err(path, "Endpoint absent or ambiguous in this direction"));
            }
            if !is_default {
                bound = Some(key.clone());
                let role = direction.as_str();
                let member = n.path.rsplit('.').next().unwrap();
                target = provider(&format!("system.audio.devices.{role}[{key}].{member}"))?;
            }
        }
        self.validate_namespace_ref_arg(&target, args)?;
        self.adapter
            .namespace_set(&target, args, blob, dry)
            .map(|mut r| {
                if let Some(id) = bound {
                    r.message = format!("Endpoint {id}. {}", r.message);
                }
                retag(S2Response::NamespaceReceipt(r), path)
            })
    }

    pub(super) fn normalized_run(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        if let Some(n) = manifest::resolve(path) {
            if n.shape != Shape::Action {
                return Err(err(path, "Expected an action"));
            }
            if n.provider == "system.services" {
                if !args.is_empty() {
                    return Err(err(path, "Service actions accept only --dry-run"));
                }
                return self.execute_command(S2Command::ServiceAction {
                    id: path.item_key.clone().ok_or_else(|| missing(path))?,
                    verb: s2_spec::ServiceVerb::parse(path.member.as_deref().unwrap_or_default())
                        .ok_or_else(|| err(path, "Unknown service action"))?,
                    dry_run: dry,
                });
            }
            return self
                .execute_namespace_run(&provider(n.provider)?, args, dry)
                .map(|r| retag(r, path));
        }
        self.execute_namespace_run(path, args, dry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn engine() -> S2Engine {
        S2Engine::with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider))
    }

    #[test]
    fn evidence_is_typed_scoped_and_non_authoritative() {
        let e = engine();
        let detailed = |cmd: &str| match e.execute_str(cmd).unwrap() {
            S2Response::NamespaceRead(NamespaceReadReport {
                value: NamespaceValue::Subtree { entries },
                ..
            }) => entries,
            r => panic!("unexpected {r:?}"),
        };
        let battery = detailed("battery.present --details");
        assert_eq!(battery["value"], false);
        assert_eq!(battery["evidence"]["basis"], "absent");
        assert!(battery["evidence"]["observed_at_ms"].as_u64().unwrap() > 0);
        let root = detailed("battery --details");
        assert_eq!(root["present"], false);
        let inactive = detailed("playback.active --details");
        assert!(inactive["value"].is_null());
        assert_eq!(inactive["evidence"]["confidence"], "unknown");
        let S2Response::QueryResult { rows, .. } =
            e.execute_str("capability.inventory --details").unwrap()
        else {
            panic!()
        };
        let row = |key: &str| rows.iter().find(|r| r["namespace"] == key).unwrap();
        assert_eq!(row("system.power.battery.present")["last_known"], "absent");
        assert_eq!(row("system.audio.playback.inventory")["basis"], "connected");
        assert_eq!(row("system.display.inventory")["basis"], "enumerated");
        #[cfg(not(feature = "media"))]
        assert_eq!(row("system.display.capture")["basis"], "unsupported");
        #[cfg(feature = "media")]
        {
            assert_eq!(row("system.display.capture")["basis"], "declared");
            assert_eq!(row("system.display.capture")["has_gap"], false);
            assert_eq!(
                row("system.display.capture")["suggestion_ids"],
                "preview-jpeg"
            );
        }
        assert_eq!(row("system.power.battery.present")["has_gap"], false);
        assert!(row("system.display.capture")["hardware_present"].is_null());
        let S2Response::QueryResult { rows, .. } = e
            .catalog_for_caller(WireQuery::default(), true, TrustRing::Lan, true)
            .unwrap()
        else {
            panic!()
        };
        let mic = rows
            .iter()
            .find(|r| r["namespace"] == "system.audio.recording.inventory")
            .unwrap();
        assert_eq!(mic["caller_permitted"], false);
        assert!(mic["last_known"].is_null());
        assert_eq!(mic["gap"], "policy");
        assert!(mic["remediation"].is_null());
        assert!(mic["suggestion_ids"].is_null());
        assert!(
            rows.iter()
                .find(|r| r["namespace"] == "system.display.capture")
                .unwrap()["suggestion_ids"]
                .is_null()
        );
        assert_ne!(mic["basis"], "connected");
        for (cmd, basis) in [
            ("thermal.readings --details", "empty_inventory"),
            ("gpu.acceleration --details", "unavailable"),
            ("condition.inventory --details", "derived"),
        ] {
            let S2Response::QueryResult {
                evidence: Some(meta),
                ..
            } = e.execute_str(cmd).unwrap()
            else {
                panic!("{cmd}")
            };
            assert_eq!(meta.basis, basis, "{cmd}");
        }
    }

    #[test]
    fn gap_projection_is_selectable_without_changing_observations() {
        let e = engine();
        let S2Response::QueryResult{rows,..}=e.execute_str("capability.inventory where has_gap=true select namespace,gap,explanation,remediation --details").unwrap() else {panic!()};
        assert!(
            rows.iter()
                .all(|r| r["gap"].is_string() && r["explanation"].is_string())
        );
        assert!(rows.iter().any(
            |r| r["namespace"] == "system.thermal.readings" && r["gap"] == "sensor_unavailable"
        ));
        let S2Response::QueryResult {
            evidence: Some(meta),
            ..
        } = e.execute_str("gpu.acceleration --details").unwrap()
        else {
            panic!()
        };
        assert_eq!(meta.gap.as_ref().unwrap().code, "profiles_unreported");
        let S2Response::QueryResult { rows, .. } = e
            .execute_str("capability.inventory select namespace,suggestion_ids")
            .unwrap()
        else {
            panic!()
        };
        assert!(rows.iter().all(|r| r["suggestion_ids"].is_null()));
    }

    #[test]
    fn normalized_catalog_paths() {
        let e = engine();
        let mut failures = Vec::new();
        let mut check = |cmd: String| {
            if let Err(err) = e.execute_str(&cmd) {
                #[cfg(not(feature = "media"))]
                if matches!(cmd.as_str(), "system.display.capture" | "system.display.preview")
                    && matches!(err, S2Error::CapabilityUnavailable { .. })
                {
                    return;
                }
                if cmd == "system.display.virtual"
                    && matches!(err, S2Error::CapabilityUnavailable { .. })
                {
                    return;
                }
                failures.push(format!("{cmd}: {err:?}"));
            }
        };
        for n in manifest::NODES {
            check(format!("describe {}", n.path));
            if !matches!(n.shape, Shape::Stream | Shape::Action) && !n.path.contains("/k.") {
                check(n.path.to_string());
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn normalized_shortcuts_and_keys() {
        let e = engine();
        for cmd in [
            "playback",
            "recording.inventory where connected select id",
            "playback.volume",
            "recording/usb-mic-shure.muted",
            "battery",
            "battery.present",
            "battery where present=false select present",
            "power select source,battery.present,external.online",
            "watch recording/usb-mic-shure.spectrum take 1",
            "watch playback.samples as wav",
            "condition[thermal.pressure].severity",
            "metric[cpu.total]",
            "session.inventory",
            "package.manager.inventory",
            "power.wake_on_lan.inventory",
            "set playback.default speakers-realtek --dry-run",
            "set recording/usb-mic-shure.muted true --dry-run",
        ] {
            e.execute_str(cmd)
                .unwrap_or_else(|err| panic!("{cmd}: {err:?}"));
        }
        for cmd in [
            "recording/speakers-realtek.volume",
            "playback/usb-mic-shure",
            "set recording.default speakers-realtek --dry-run",
            "battery/absent.charge",
            "battery.inventory/absent",
            "playback.inventory/speakers-realtek",
        ] {
            assert!(e.execute_str(cmd).is_err(), "{cmd}");
        }
        assert!(matches!(
            e.execute_str("battery.present").unwrap(),
            S2Response::NamespaceRead(NamespaceReadReport {
                value: NamespaceValue::Bool { value: false },
                ..
            })
        ));
        assert!(matches!(
            e.execute_str("clipboard").unwrap(),
            S2Response::NamespaceRead(NamespaceReadReport {
                value: NamespaceValue::Subtree { .. },
                ..
            })
        ));
    }

    #[cfg(feature = "fleet")]
    #[test]
    fn normalized_global_inventory() {
        let e = engine();
        let result = e
            .execute_str("fleet/all global metric.inventory orderby id take 2 select id")
            .unwrap();
        let S2Response::FleetResult {
            aggregation: Some(agg),
            failures,
            results,
            ..
        } = result
        else {
            panic!("missing aggregation")
        };
        assert!(!results.is_empty(), "{failures:?}");
        assert_eq!(agg.rows.len(), 2);
    }

    #[test]
    fn caller_permit_applies_to_typed_gpu_inventory() {
        let e = engine();
        e.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        let read = |ring, query| {
            e.execute_resource_query("system.compute.gpu.inventory", query, None, false, ring, true)
        };
        let filter = WireQuery::try_from(json!({
            "filter": {"field":"native_instance_id","op":"eq","value":"probe"}
        }))
        .unwrap();
        let S2Response::QueryResult { rows: local, .. } =
            read(TrustRing::Local, WireQuery::default()).unwrap()
        else {
            panic!("expected GPU rows");
        };
        assert!(local.iter().any(|r| r["native_instance_id"]
            .as_str()
            .is_some_and(|id| id != "[redacted]")));
        assert!(read(TrustRing::Local, filter.clone()).is_ok());
        for ring in [TrustRing::Lan, TrustRing::Mesh] {
            let S2Response::QueryResult { rows, .. } = read(ring, WireQuery::default()).unwrap()
            else {
                panic!("expected GPU rows");
            };
            assert_eq!(rows.len(), local.len());
            for (visible, original) in rows.iter().zip(&local) {
                assert_eq!(visible["id"], original["id"]);
                assert_eq!(visible["native_instance_id"], "[redacted]");
            }
            assert!(matches!(
                read(ring, filter.clone()),
                Err(S2Error::Query { .. })
            ));
        }
        assert!(matches!(
            read(TrustRing::Off, WireQuery::default()),
            Err(S2Error::PolicyDenied(_))
        ));
    }

    #[test]
    fn normalized_structured_reads() {
        let e = engine();
        assert!(
            e.execute_str("run service/EventLog.restart --dry-run")
                .is_ok()
        );
        let read = |name, key, ring| {
            e.execute_resource_query(name, WireQuery::default(), key, false, ring, true)
        };
        assert!(
            read(
                "condition[thermal.pressure].severity",
                None,
                TrustRing::Local
            )
            .is_ok()
        );
        assert!(read("recording.inventory", None, TrustRing::Lan).is_err());
        assert!(
            read(
                "recording.inventory",
                Some("usb-mic-shure"),
                TrustRing::Mesh
            )
            .is_err()
        );
        assert!(
            read(
                "playback.inventory",
                Some("speakers-realtek"),
                TrustRing::Local
            )
            .is_ok()
        );
        assert!(read("power.shutdown", None, TrustRing::Local).is_err());
        assert!(read("playback.inventory", Some("key].volume"), TrustRing::Local).is_err());
        assert!(e.proto_schema("playback.inventory").is_ok());
    }
}
