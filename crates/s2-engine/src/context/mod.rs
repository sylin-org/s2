use super::*;
use crate::permits::permit_for_ring;
#[cfg(feature = "media")]
use crate::{RawDisplayImage, display};
use linqr::prelude::{LinqSource, Permit};
use linqr_wire::{Questions, WireError, WireExecError, WireResponse};
use s2_spec::{
    Archetype, Catalog, ResourcePath,
    catalog::{ResourceNode, Shape},
    context::{
        compute::Cpu,
        desktop::Endpoint,
        meta::InventorySummary,
        power::{Battery, Power, source},
    },
};
use serde_json::json;
use std::collections::BTreeSet;
#[cfg(test)]
use std::collections::HashSet;
mod compute;
mod desktop;
mod device;
mod host;
mod meta;
mod network;
mod packages;
mod power;
mod runtime;
mod storage;

pub(crate) fn codec_entity(entity: &str) -> &str {
    if let Some(id) = ResourcePath::resolve(entity) {
        return id.name();
    }
    NamespacePath::parse(entity)
        .ok()
        .and_then(|path| Catalog::resolve(&path))
        .and_then(|n| schema(n.path))
        .map_or(entity, |(key, _)| key)
}

pub(crate) fn schema(path: &str) -> Option<(&'static str, &'static Schema)> {
    let n = s2_spec::Catalog::lookup(path)?;
    Some((n.path, n.schema?()))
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
impl S2Engine {
    fn value(&self, path: &NamespacePath, v: Value) -> Result<S2Response, S2Error> {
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
        self.read_report(path, value)
    }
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
    let col = Catalog::resolve(path)
        .ok_or_else(|| missing(path))?
        .presentation
        .key_column;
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
impl S2Engine {
    fn leaf(&self, path: &NamespacePath, root: &str, mut v: Value) -> Result<S2Response, S2Error> {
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
        self.value(path, v)
    }
}
const BAT: &str = "system.power.battery";
const PLAY: &str = "system.audio.playback";
const REC: &str = "system.audio.recording";

#[cfg(all(test, feature = "fleet"))]
pub(crate) fn finish_wire_query<T: Queryable>(
    domain: ResourcePath,
    archetype: Archetype,
    rows: &[T],
    query: WireQuery,
    details: bool,
) -> Result<S2Response, S2Error> {
    finish_permitted_query(
        permit_for_ring(domain, TrustRing::Local, &CapabilityPolicy::default()),
        domain,
        archetype,
        rows,
        query,
        details,
    )
}

pub(crate) fn finish_permitted_query<T: Queryable>(
    permit: Permit<'static, T>,
    domain: ResourcePath,
    archetype: Archetype,
    rows: &[T],
    query: WireQuery,
    details: bool,
) -> Result<S2Response, S2Error> {
    let schema = schema_for_domain(domain).unwrap_or_else(T::schema);
    present_rows(
        permit,
        domain.name(),
        archetype.as_str(),
        schema,
        rows,
        query,
        details,
    )
}

pub(crate) fn finish_typed_wire_query<T: Queryable>(
    caller_ring: TrustRing,
    domain_name: &str,
    archetype_label: &str,
    schema: &'static Schema,
    rows: &[T],
    query: WireQuery,
    details: bool,
) -> Result<S2Response, S2Error> {
    let permit = s2_spec::permits::permit_for_authorized_source(caller_ring);
    present_rows(
        permit,
        domain_name,
        archetype_label,
        schema,
        rows,
        query,
        details,
    )
}

fn present_rows<T: Queryable>(
    permit: Permit<'static, T>,
    domain_name: &str,
    archetype_label: &str,
    schema: &'static Schema,
    rows: &[T],
    query: WireQuery,
    details: bool,
) -> Result<S2Response, S2Error> {
    let total_unfiltered = rows.len();
    let wire_resp = ask_rows(permit, rows, &query, domain_name, schema)?;
    let out_rows = match wire_resp {
        WireResponse::Rows(values) | WireResponse::Groups(values) => values,
        WireResponse::Summary(map) => vec![Value::Object(map)],
        WireResponse::Count(count) => {
            return Ok(S2Response::ScalarCount {
                domain: domain_name.to_owned(),
                count,
            });
        }
        WireResponse::Exists(exists) => {
            return Ok(S2Response::ScalarExists {
                domain: domain_name.to_owned(),
                exists,
            });
        }
        WireResponse::Page(page) => {
            return Ok(S2Response::QueryPage {
                domain: domain_name.to_owned(),
                archetype: archetype_label.to_owned(),
                total_unfiltered,
                rows: page.items,
                details,
                next_cursor: page.next_cursor,
                has_more: page.has_more,
                applied_wire_query: query,
            });
        }
    };
    Ok(S2Response::QueryResult {
        domain: domain_name.to_owned(),
        archetype: archetype_label.to_owned(),
        count: out_rows.len(),
        total_unfiltered,
        rows: out_rows,
        details,
        evidence: None,
        applied_wire_query: query,
    })
}

// Source policy has already restricted these typed rows before totals or predicates.
fn ask_rows<T: Queryable>(
    permit: Permit<'static, T>,
    rows: &[T],
    query: &WireQuery,
    domain: &str,
    schema: &'static Schema,
) -> Result<WireResponse, S2Error> {
    // User input (including namespace item keys) must never become a trace label.
    let label = ResourcePath::resolve(domain).map_or(T::NAME, |d| d.name());
    let question = permit.answers(DEFAULT_WIRE_LIMITS).compile(query)
        .map_err(|e| {
            let err = WireExecError::<linqr::EvalError>::Wire(e);
            tracing::warn!(target: "linqr", event="s2.query.rejected", operation=label, error_kind=err.kind_label());
            map_schema_wire_error(schema, domain, err)
        })?;
    let answer = if tracing::enabled!(target: "linqr", tracing::Level::WARN)
        || tracing::enabled!(target: "linqr", tracing::Level::INFO)
        || tracing::enabled!(target: "linqr", tracing::Level::DEBUG)
    {
        let monitor = linqr_tracing::TracingMonitor::new(label)
            .with_error_kinds_only(true)
            .monitor();
        rows.observe(monitor)
            .ask(&question)
            .map(|(answer, _)| answer)
    } else {
        rows.ask(&question)
    };
    answer.map_err(|err| map_schema_wire_error(schema, domain, err))
}

fn join_budget(domain: &str, parents: usize, children: usize) -> Result<usize, S2Error> {
    let budget = DEFAULT_WIRE_LIMITS.max_take;
    if parents.saturating_add(children) > budget {
        return Err(S2Error::Query {
            domain: domain.into(),
            message: format!("Join input exceeds the {budget} row budget"),
            hint: "Narrow the source before joining.".into(),
        });
    }
    Ok(budget)
}

// Only the approved child key crosses into the local relationship.
fn correlate<P: Clone, C: Queryable>(
    parents: Vec<P>,
    key: impl Fn(&P) -> String,
    children: &[C],
    permit: Permit<'static, C>,
    clause: &HavingClause,
    field: &str,
    domain: &str,
) -> Result<Vec<P>, S2Error> {
    use linqr::prelude::*;
    let budget = join_budget(domain, parents.len(), children.len())?;
    let keys = permit
        .compile(&clause.wire_query)
        .map_err(WireExecError::Wire)
        .and_then(|rule| rule.matching_keys(children, &[field], budget - parents.len()))
        .map_err(|err| map_schema_wire_error(C::schema(), domain, err))?;
    let right: Vec<_> = keys
        .into_iter()
        .filter_map(|mut tuple| match tuple.pop()? {
            Scalar::Str(s) if field == "service_id" => Some(s.to_ascii_lowercase()),
            Scalar::Str(s) => Some(s),
            Scalar::U64(n) => Some(n.to_string()),
            Scalar::I64(n) => Some(n.to_string()),
            _ => None,
        })
        .collect();
    let left: Vec<_> = parents
        .iter()
        .enumerate()
        .map(|(position, row)| (key(row), position as u64))
        .collect();
    let (outer, inner) = locally((&left, &right), budget);
    let matches = if clause.negated {
        outer.without(inner.on(|p, c| p.0 == *c)).all()
    } else {
        outer.with(inner.on(|p, c| p.0 == *c)).all()
    }
    .map_err(|err| S2Error::Query {
        domain: domain.into(),
        message: err.to_string(),
        hint: "Reduce join inputs.".into(),
    })?;
    Ok(matches
        .into_iter()
        .map(|row| parents[row.1 as usize].clone())
        .collect())
}

fn map_schema_wire_error<E: std::fmt::Display>(
    schema: &'static Schema,
    domain_label: &str,
    err: WireExecError<E>,
) -> S2Error {
    match err {
        WireExecError::Wire(we) => {
            let hint = match &we {
                WireError::UnknownField(_) => {
                    format!(
                        "Valid fields for `{domain_label}`: {}",
                        valid_fields_hint(schema)
                    )
                }
                _ => format!(
                    "Run `s2 describe {domain_label}` to inspect field types and enum values."
                ),
            };
            S2Error::Query {
                domain: domain_label.to_owned(),
                message: we.to_string(),
                hint,
            }
        }
        WireExecError::Source(se) => S2Error::Query {
            domain: domain_label.to_owned(),
            message: se.to_string(),
            hint: format!("Run `s2 describe {domain_label}` for supported query syntax."),
        },
    }
}

impl S2Engine {
    pub(crate) fn host_label(&self) -> String {
        self.adapter
            .host_facts()
            .map(|f| f.hostname)
            .unwrap_or_else(|_| self.adapter.info().adapter_id)
    }

    pub(crate) fn enrich_capability_unavailable(&self, err: S2Error) -> S2Error {
        let S2Error::CapabilityUnavailable {
            namespace,
            host,
            reason,
            mut siblings,
        } = err
        else {
            return err;
        };

        if siblings.is_empty() {
            let caps = self.adapter.namespace_capabilities();
            let parent_prefix = NamespacePath::parse(&namespace)
                .map(|p| p.parent_prefix())
                .unwrap_or_else(|_| match namespace.rsplit_once('.') {
                    Some((p, _)) => p.to_owned(),
                    None => namespace.clone(),
                });
            let prefix_dot = format!("{parent_prefix}.");

            let mut found: BTreeSet<String> = caps
                .iter()
                .filter(|d| {
                    !d.namespace.eq_ignore_ascii_case(&namespace)
                        && (d.namespace.eq_ignore_ascii_case(&parent_prefix)
                            || d.namespace
                                .to_ascii_lowercase()
                                .starts_with(&prefix_dot.to_ascii_lowercase()))
                })
                .map(|d| d.namespace.clone())
                .collect();

            if found.is_empty() {
                for d in &caps {
                    if let Ok(parsed) = NamespacePath::parse(&d.namespace)
                        && let Some(root) = parsed.top_level_namespace()
                    {
                        found.insert(root);
                    }
                }
            }
            siblings = found.into_iter().collect();
        }

        let resolved_host = if host.trim().is_empty() {
            self.host_label()
        } else {
            host
        };

        S2Error::CapabilityUnavailable {
            namespace,
            host: resolved_host,
            reason,
            siblings,
        }
    }
}

/// One entry point for bound local, structured and remote operations.
pub enum ResourceRequest<'a> {
    Read {
        path: &'a NamespacePath,
        query: Option<Box<WireQuery>>,
        details: bool,
        having: Option<&'a HavingClause>,
        mime: Option<&'a str>,
        capture: Option<DisplayCaptureOptions>,
        out: Option<S2OutputFormat>,
    },
    Write {
        path: &'a NamespacePath,
        args: &'a [String],
        blob: Option<(&'a str, &'a [u8])>,
        dry: bool,
    },
    Run {
        path: &'a NamespacePath,
        args: &'a [String],
        dry: bool,
    },
    Watch(Box<WatchSpec>),
}

struct Read<'a> {
    path: &'a NamespacePath,
    node: &'static ResourceNode,
    q: Option<WireQuery>,
    having: Option<&'a HavingClause>,
    details: bool,
    mime: Option<&'a str>,
    capture: Option<DisplayCaptureOptions>,
    out: Option<S2OutputFormat>,
}

pub(crate) fn validate_resource(
    path: &NamespacePath,
    action: PolicyVerb,
    args: &[String],
    _dry: bool,
) -> Result<&'static ResourceNode, S2Error> {
    if &provider(&path.canonical)? != path {
        return Err(err(path, "Invalid resource selector"));
    }
    let node = Catalog::resolve(path).ok_or_else(|| err(path, "Unknown resource"))?;
    match action {
        PolicyVerb::Read if matches!(node.shape, Shape::Action | Shape::Stream) => {
            return Err(err(
                path,
                "Use plan or do for an action, or watch for a stream",
            ));
        }
        PolicyVerb::Run if node.shape != Shape::Action => {
            return Err(err(path, "Expected an action"));
        }
        PolicyVerb::Write if node.shape != Shape::Control => {
            return Err(err(path, "Property is not writable"));
        }
        PolicyVerb::Run if node.params.is_empty() && node.ops.is_empty() && !args.is_empty() => {
            return Err(err(path, "This action takes no arguments"));
        }
        _ => {}
    }
    if matches!(action, PolicyVerb::Write | PolicyVerb::Run) {
        crate::linq_parser::actions::retired(args)?;
    }
    Ok(node)
}

/// Bind the domain parameters that are independent of any live observation.
pub(crate) fn validate_intent(
    path: &NamespacePath,
    action: PolicyVerb,
    args: &[String],
    dry: bool,
) -> Result<&'static ResourceNode, S2Error> {
    let node = validate_resource(path, action, args, dry)?;
    match Catalog::owner(node).name {
        "host" if node.path == "system.host.name" => {
            crate::intent::HostName::parse(args).map(|_| ())
        }
        "desktop"
            if node.path.starts_with("system.audio.")
                && (node.path.ends_with(".volume") || node.path.ends_with(".muted")) =>
        {
            let [raw] = args else {
                return Err(err(path, "Expected one audio value"));
            };
            if node.path.ends_with(".volume") {
                crate::intent::volume(node.path, raw).map(|_| ())
            } else {
                crate::intent::mute(node.path, raw, false).map(|_| ())
            }
        }
        "packages" => packages::validate_intent(path, args),
        "power" => power::validate_intent(path, args, dry),
        _ => Ok(()),
    }?;
    Ok(node)
}

impl S2Engine {
    pub fn execute(&self, request: ResourceRequest<'_>) -> Result<S2Response, S2Error> {
        use ResourceRequest::*;
        let (path, verb) = match &request {
            Read { path, .. } => (*path, PolicyVerb::Read),
            Write { path, dry, .. } => (
                *path,
                if *dry {
                    PolicyVerb::Read
                } else {
                    PolicyVerb::Write
                },
            ),
            Run { path, dry, .. } => (
                *path,
                if *dry {
                    PolicyVerb::Read
                } else {
                    PolicyVerb::Run
                },
            ),
            Watch(_) => return self.prepare_watch(request),
        };
        let node = match &request {
            Read { .. } => validate_resource(path, PolicyVerb::Read, &[], false)?,
            Write { args, dry, .. } => validate_intent(path, PolicyVerb::Write, args, *dry)?,
            Run { args, dry, .. } => validate_intent(path, PolicyVerb::Run, args, *dry)?,
            Watch(_) => unreachable!(),
        };
        if matches!(verb, PolicyVerb::Write | PolicyVerb::Run) && self.caller_ring == TrustRing::Lan
        {
            return Err(err(path, "Unverified callers cannot mutate resources"));
        }
        self.check_policy(
            &path.canonical,
            verb,
            self.caller_ring,
            self.caller_read_only,
        )?;
        match request {
            Read {
                path,
                query: q,
                details,
                having,
                mime,
                capture,
                out,
            } => {
                let read = self.dispatch_read(self::Read {
                    path,
                    node,
                    q: q.map(|query| *query),
                    having,
                    details,
                    mime,
                    capture,
                    out,
                })?;
                if node.path.starts_with(BAT)
                    || matches!(
                        node.path,
                        "system.compute.gpu.acceleration" | "system.storage.drive.health"
                    )
                {
                    return Ok(read);
                }
                Ok(self.annotate(path, read, details, None))
            }
            Write {
                path,
                args,
                blob,
                dry,
            } => match (Catalog::owner(node).name, node.shape) {
                ("host", Shape::Control) if node.path == "system.host.name" && blob.is_none() => {
                    self.rename_host(node.path, args, dry)
                }
                ("desktop", Shape::Control) => self.write_control(path, args, blob, dry),
                _ => Err(err(path, "Property is not writable")),
            },
            Run { path, args, dry } => match Catalog::owner(node).name {
                "runtime" => self.run_runtime(path, args, dry),
                "power" => self.run_power(path, args, dry),
                "packages" => self.run_packages(path, args, dry),
                "desktop" => self
                    .adapter
                    .namespace_run(path, args, dry)
                    .map(S2Response::NamespaceReceipt)
                    .map_err(|e| self.enrich_capability_unavailable(e)),
                _ => Err(err(path, "No action registered")),
            },
            Watch(_) => unreachable!(),
        }
    }
    fn prepare_watch(&self, request: ResourceRequest<'_>) -> Result<S2Response, S2Error> {
        let ResourceRequest::Watch(spec) = request else {
            unreachable!()
        };
        S2Command::Watch(*spec.clone()).plan()?.authorize(
            self,
            self.caller_ring,
            self.caller_read_only,
        )?;
        Ok(S2Response::WatchRequired(*spec))
    }
    pub(crate) fn execute_namespace_get(
        &self,
        path: &NamespacePath,
        mime: Option<&str>,
        q: Option<WireQuery>,
        details: bool,
        capture: Option<DisplayCaptureOptions>,
        out: Option<S2OutputFormat>,
    ) -> Result<S2Response, S2Error> {
        self.execute(ResourceRequest::Read {
            path,
            mime,
            query: q.map(Box::new),
            details,
            having: None,
            capture,
            out,
        })
    }
    pub fn execute_namespace_set_blob(
        &self,
        path: &NamespacePath,
        args: &[String],
        mime: &str,
        bytes: &[u8],
        dry_run: bool,
    ) -> Result<S2Response, S2Error> {
        self.execute(ResourceRequest::Write {
            path,
            args,
            blob: Some((mime, bytes)),
            dry: dry_run,
        })
    }
    /// Executes a [`WireQuery`] JSON AST directly against `domain` (used by Web/MCP clients).
    pub fn execute_wire_query(
        &self,
        domain: ResourcePath,
        query: WireQuery,
        point_key: Option<&str>,
    ) -> Result<S2Response, S2Error> {
        self.execute_wire_query_with_details(domain, query, point_key, point_key.is_some())
    }

    /// Executes a [`WireQuery`] JSON AST directly against `domain` with an explicit `details` flag.
    pub fn execute_wire_query_with_details(
        &self,
        domain: ResourcePath,
        query: WireQuery,
        point_key: Option<&str>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        self.execute_resource_query(
            domain.name(),
            query,
            point_key,
            details,
            self.caller_ring,
            self.caller_read_only,
        )
    }

    pub(crate) fn execute_domain_query(&self, dq: DomainQuery) -> Result<S2Response, S2Error> {
        if dq.having.is_none() {
            return self.execute_wire_query_with_details(
                dq.domain,
                dq.wire_query,
                dq.point_key.as_deref(),
                dq.details,
            );
        }
        let path = provider(dq.domain.name())?;
        self.execute(ResourceRequest::Read {
            path: &path,
            mime: None,
            query: Some(Box::new(dq.wire_query)),
            details: dq.details,
            having: dq.having.as_ref(),
            capture: None,
            out: None,
        })
    }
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
                || Catalog::lookup(&format!("{root}.inventory")).is_none()
                || !NamespacePath::is_valid_item_key(id)
            {
                return Err(err(&path, "Expected a single inventory key"));
            }
            path = provider(&format!("{root}[{id}]"))?;
        }

        let node = Catalog::resolve(&path).ok_or_else(|| err(&path, "Unknown resource"))?;
        let q = if wire == WireQuery::default()
            && (!matches!(node.shape, Shape::Inventory | Shape::Table) || path.item_key.is_some())
        {
            None
        } else if (node.shape == Shape::Table || path.item_key.is_none()) && node.schema.is_some() {
            Some(wire)
        } else {
            return Err(err(&path, "This read does not accept a query"));
        };
        self.for_caller(ring, read_only)
            .execute_namespace_get(&path, None, q, details, None, None)
    }

    fn dispatch_read(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node: n,
            ref q,
            ..
        } = read;
        let name = n.path;
        if Catalog::target(path).is_none() {
            if q.is_some() {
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
                return self.value(
                    path,
                    entries
                        .get(path.member.as_ref().unwrap())
                        .cloned()
                        .unwrap_or(Value::Null),
                );
            }
            return Err(missing(path));
        }
        if path.item_key.is_some()
            && n.shape == Shape::Inventory
            && !name.starts_with(BAT)
            && !name.starts_with(PLAY)
            && !name.starts_with(REC)
        {
            // Apply the authorized key predicate before the ordinary page cap.
            // A second hit is enough to reject an ambiguous instance.
            let key = path.item_key.as_deref().ok_or_else(|| missing(path))?;
            let value = if name == "system.process.inventory" {
                json!(key.parse::<u64>().map_err(|_| missing(path))?)
            } else {
                json!(key)
            };
            let query = WireQuery {
                filter: Some(linqr_wire::WireFilter::Predicate {
                    field: n.presentation.key_column.into(),
                    op: linqr_wire::WireOp::Eq,
                    value: Some(value),
                }),
                take: Some(2),
                ..Default::default()
            };
            let result =
                self.execute_namespace_get(&provider(name)?, None, Some(query), true, None, None)?;
            if let S2Response::QueryResult { rows, .. } = result {
                return self.value(path, select_item(path, &rows)?);
            }
            return Err(missing(path));
        }
        if n.shape == Shape::Root
            && !matches!(name, BAT | PLAY | REC | "system.capability")
            && let Some(list) = Catalog::lookup(&format!("{name}.inventory"))
        {
            return self.summarize(path, name, list, q.clone(), read.details);
        }
        match Catalog::owner(n).name {
            "host" => self.read_host(read),
            "compute" => self.read_compute(read),
            "storage" => self.read_storage(read),
            "device" => self.read_device(read),
            "runtime" => self.read_runtime(read),
            "network" => self.read_network(read),
            "power" => self.read_power(read),
            "packages" => self.read_packages(read),
            "desktop" => self.read_desktop(read),
            "meta" => self.read_meta(read),

            _ => Err(err(path, "No context registered")),
        }
    }

    fn summarize(
        &self,
        path: &NamespacePath,
        name: &str,
        list: &ResourceNode,
        q: Option<WireQuery>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        let r = self.execute_namespace_get(&provider(list.path)?, None, None, true, None, None)?;
        if let S2Response::QueryResult {
            rows: records,
            total_unfiltered,
            ..
        } = r
        {
            let count = total_unfiltered as u64;
            if q.is_some() {
                return rows(
                    self.caller_ring,
                    path,
                    &[InventorySummary { count }],
                    q,
                    details,
                );
            }
            if records.len() != total_unfiltered {
                // Never expose a partial-page statistic as a complete aggregate.
                return self.value(
                    path,
                    json!({"count":count,"inventory":records,"complete":false}),
                );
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
                    data[role] = json!(records.iter().filter(|r| r["direction"] == role).count());
                }
            }
            if name == "system.session" {
                let r = self.execute_session_get(path)?;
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
            return self.value(path, data);
        }

        Err(missing(path))
    }
}
#[cfg(test)]
pub(crate) use meta::descriptors;
pub(crate) use meta::hide_projection_only;
#[cfg(test)]
mod tests {
    use super::*;
    fn engine() -> S2Engine {
        S2Engine::isolated_with_fleet(Arc::new(FixtureAdapter), Arc::new(FixtureFleetProvider))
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
        let battery = detailed("battery.present details");
        assert_eq!(battery["value"], false);
        assert_eq!(battery["evidence"]["basis"], "absent");
        assert!(battery["evidence"]["observed_at_ms"].as_u64().unwrap() > 0);
        let root = detailed("battery details");
        assert_eq!(root["present"], false);
        let inactive = detailed("playback.active details");
        assert!(inactive["value"].is_null());
        assert_eq!(inactive["evidence"]["confidence"], "unknown");
        let S2Response::QueryResult { rows, .. } =
            e.execute_str("capability.inventory details").unwrap()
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
            ("thermal.readings details", "empty_inventory"),
            ("gpu.acceleration details", "unavailable"),
            ("condition.inventory details", "derived"),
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
        let S2Response::QueryResult{rows,..}=e.execute_str("capability.inventory where has_gap=true select namespace,gap,explanation,remediation details").unwrap() else {panic!()};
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
        } = e.execute_str("gpu.acceleration details").unwrap()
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
                if matches!(
                    cmd.as_str(),
                    "system.display.capture" | "system.display.preview"
                ) && matches!(err, S2Error::CapabilityUnavailable { .. })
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
        for n in Catalog::nodes() {
            check(format!("describe {}", n.path));
            if n.path == "system.power.policy" {
                // This adapter has no OS policy backend. It must never inspect
                // or change the machine that happens to run the test suite.
                for cmd in [n.path, "power.policy plan awake", "power.policy do restore"] {
                    assert!(matches!(e.execute_str(cmd),
                        Err(S2Error::CapabilityUnavailable { namespace, .. }) if namespace == n.path));
                }
                continue;
            }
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
            #[cfg(feature = "media")]
            "watch playback.samples as wav",
            "condition[thermal.pressure].severity",
            "metric[cpu.total]",
            "session.inventory",
            "package.manager.inventory",
            "power.wake_on_lan.inventory",
            "plan set playback.default speakers-realtek",
            "plan set recording/usb-mic-shure.muted true",
        ] {
            e.execute_str(cmd)
                .unwrap_or_else(|err| panic!("{cmd}: {err:?}"));
        }
        for cmd in [
            #[cfg(not(feature = "media"))]
            "watch playback.samples as wav",
            "recording/speakers-realtek.volume",
            "playback/usb-mic-shure",
            "plan set recording.default speakers-realtek",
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
            e.execute_resource_query(
                "system.compute.gpu.inventory",
                query,
                None,
                false,
                ring,
                true,
            )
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
        assert!(local.iter().any(|r| {
            r["native_instance_id"]
                .as_str()
                .is_some_and(|id| id != "[redacted]")
        }));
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
        assert!(e.execute_str("service/EventLog plan restart").is_ok());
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
