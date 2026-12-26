use crate::permits::permit_for_ring;
use crate::{
    DEFAULT_WIRE_LIMITS, DomainQuery, HavingClause, S2Engine, S2Error, S2Response,
    assemble_machine_card_with_policy, assemble_this_rollup, enrich_machine_card_with_koi,
    schema_for_domain, valid_fields_hint,
};
use linqr::entity::{Queryable, Schema};
use linqr::prelude::{LinqSource, Permit};
use linqr_wire::{Questions, WireError, WireExecError, WireQuery, WireResponse};
use s2_spec::{Archetype, CanonicalDomain, CapabilityPolicy, CardMode, PolicyVerb, TrustRing};
use serde_json::Value;
#[cfg(test)]
use std::collections::HashSet;

impl S2Engine {
    /// Executes a [`WireQuery`] JSON AST directly against `domain` (used by Web/MCP clients).
    pub fn execute_wire_query(
        &self,
        domain: CanonicalDomain,
        query: WireQuery,
        point_key: Option<&str>,
    ) -> Result<S2Response, S2Error> {
        self.execute_wire_query_with_details(domain, query, point_key, point_key.is_some())
    }

    /// Executes a [`WireQuery`] JSON AST directly against `domain` with an explicit `details` flag.
    pub fn execute_wire_query_with_details(
        &self,
        domain: CanonicalDomain,
        query: WireQuery,
        point_key: Option<&str>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        self.execute_wire_query_inner(domain, query, point_key, None, details)
    }

    pub(super) fn execute_domain_query(&self, dq: DomainQuery) -> Result<S2Response, S2Error> {
        let details = dq.details || dq.point_key.is_some();
        self.execute_wire_query_inner(
            dq.domain,
            dq.wire_query,
            dq.point_key.as_deref(),
            dq.having.as_ref(),
            details,
        )
    }

    pub(super) fn execute_wire_query_inner(
        &self,
        domain: CanonicalDomain,
        query: WireQuery,
        point_key: Option<&str>,
        having: Option<&HavingClause>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        let policy = self.policy();
        let ring = self.caller_ring;
        if ring == TrustRing::Off || domain != CanonicalDomain::Capabilities {
            policy
                .check(
                    &format!("system.telemetry.{}", domain.name()),
                    PolicyVerb::Read,
                    ring,
                    self.caller_read_only,
                )
                .map_err(|d| S2Error::PolicyDenied(Box::new(d)))?;
        }
        match domain {
            CanonicalDomain::This => {
                let rollup = assemble_this_rollup(self.adapter.as_ref())?;
                Ok(S2Response::HostRollup(rollup))
            }
            CanonicalDomain::Card => {
                let mut card = assemble_machine_card_with_policy(
                    self.adapter.as_ref(),
                    CardMode::Local,
                    0,
                    &policy,
                )?;
                let koi = self.koi_space_summary();
                enrich_machine_card_with_koi(&mut card, &koi);
                Ok(S2Response::Card(card))
            }
            CanonicalDomain::Lan => {
                let mut rows = self.fleet.discover_cards()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "lan".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Doctor => Ok(S2Response::Doctor(self.run_doctor()?)),
            CanonicalDomain::Capabilities => self.execute_capabilities_for_caller(
                query,
                point_key,
                details,
                ring,
                self.caller_read_only,
            ),
            CanonicalDomain::Memory => {
                let mut rows = self.adapter.memory_pools()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "memory".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::pool_and_claims,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Storage => {
                let mut rows = self.adapter.storage_volumes()?;
                if let Some(k) = point_key {
                    let norm = k.trim_end_matches(['\\', ':']);
                    rows.retain(|r| {
                        r.id.eq_ignore_ascii_case(norm) || r.id.eq_ignore_ascii_case(k)
                    });
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "storage".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::pool_and_claims,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Devices => {
                let (mut rows, exports) = self.adapter.devices()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "devices".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                if let Some(h) = having
                    && h.subcollection.eq_ignore_ascii_case("exports")
                {
                    rows = correlate(
                        rows,
                        |d| d.id.clone(),
                        &exports,
                        permit_for_ring(domain, ring, &policy),
                        h,
                        "device_id",
                        "devices.exports",
                    )?;
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Services => {
                let mut rows = self.adapter.services(point_key)?;
                if let Some(k) = point_key
                    && rows.is_empty()
                {
                    return Err(S2Error::NotFound {
                        domain: "services".into(),
                        id: k.to_owned(),
                    });
                }
                if let Some(h) = having
                    && h.subcollection.eq_ignore_ascii_case("dependencies")
                {
                    let deps = self.adapter.service_dependencies()?;
                    rows = correlate(
                        rows,
                        |s| s.id.to_ascii_lowercase(),
                        &deps,
                        permit_for_ring(domain, ring, &policy),
                        h,
                        "service_id",
                        "services.dependencies",
                    )?;
                } else if let Some(h) = having {
                    self.check_policy(
                        "system.telemetry.processes",
                        PolicyVerb::Read,
                        ring,
                        self.caller_read_only,
                    )?;
                    rows = correlate(
                        rows,
                        |s| s.pid.map(|pid| pid.to_string()).unwrap_or_default(),
                        &self.adapter.processes()?,
                        permit_for_ring(CanonicalDomain::Processes, ring, &policy),
                        h,
                        "id",
                        "services.processes",
                    )?;
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::lifecycle_entities,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Processes => {
                let mut rows = self.adapter.processes()?;
                if let Some(k) = point_key {
                    let pid = k.parse::<u64>().ok();
                    rows.retain(|r| pid.is_some_and(|p| r.id == p));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "processes".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                if let Some(h) = having {
                    self.check_policy(
                        "system.telemetry.sockets",
                        PolicyVerb::Read,
                        ring,
                        self.caller_read_only,
                    )?;
                    rows = correlate(
                        rows,
                        |p| p.id.to_string(),
                        &self.adapter.sockets()?,
                        permit_for_ring(CanonicalDomain::Sockets, ring, &policy),
                        h,
                        "pid",
                        "processes.sockets",
                    )?;
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::lifecycle_entities,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Sockets => {
                let mut rows = self.adapter.sockets()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "sockets".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            CanonicalDomain::Metrics => {
                let mut rows = self.adapter.metrics()?;
                if let Some(k) = point_key {
                    rows.retain(|r| r.id.eq_ignore_ascii_case(k));
                    if rows.is_empty() {
                        return Err(S2Error::NotFound {
                            domain: "metrics".into(),
                            id: k.to_owned(),
                        });
                    }
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::signals_and_streams,
                    &rows,
                    query,
                    details,
                )
            }
        }
    }
}

#[cfg(all(test, feature = "fleet"))]
pub(super) fn finish_wire_query<T: Queryable>(
    domain: CanonicalDomain,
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

pub(super) fn finish_permitted_query<T: Queryable>(
    permit: Permit<'static, T>,
    domain: CanonicalDomain,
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

pub(super) fn finish_typed_wire_query<T: Queryable>(
    caller_ring: TrustRing,
    domain_name: &str,
    archetype_label: &str,
    schema: &'static Schema,
    rows: &[T],
    query: WireQuery,
    details: bool,
) -> Result<S2Response, S2Error> {
    // Namespace providers have already checked their own source grants.
    let permit = permit_for_ring(
        CanonicalDomain::Capabilities,
        caller_ring,
        &CapabilityPolicy::default(),
    );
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
    let label = CanonicalDomain::parse(domain).map_or(T::NAME, |d| d.name());
    let execute = || {
        let question = permit
            .answers(DEFAULT_WIRE_LIMITS)
            .compile(query)
            .map_err(WireExecError::<linqr::EvalError>::Wire)?;
        rows.ask(&question)
    };
    let answer = if tracing::enabled!(target:"linqr", tracing::Level::INFO)
        || tracing::enabled!(target:"linqr", tracing::Level::DEBUG)
    {
        let span = tracing::info_span!(target:"linqr", "s2.query", domain=label);
        let _entered = span.enter();
        let mut monitor = linqr_tracing::TracingMonitor::new(label).monitor();
        linqr::Observe::<T>::on_start(&mut monitor, linqr::RunFacts::input(rows.len() as u64));
        let started = std::time::Instant::now();
        let result = execute();
        // PreparedAnswer cannot be observed directly. Report the materialized
        // answer once, without formatting a query, row, bound value or error.
        let (status, error_kind, returned) = match &result {
            Ok(WireResponse::Rows(v) | WireResponse::Groups(v)) => ("ok", "none", v.len()),
            Ok(WireResponse::Page(page)) => ("ok", "none", page.items.len()),
            Ok(_) => ("ok", "none", 1),
            Err(WireExecError::Wire(_)) => ("error", "wire", 0),
            Err(WireExecError::Source(_)) => ("error", "source", 0),
        };
        tracing::info!(target:"linqr", event="s2.query.finish", domain=label,
            elapsed_us=started.elapsed().as_micros() as u64,
            input_rows=rows.len(), output_rows=returned, status, error_kind);
        result
    } else {
        execute()
    };
    answer.map_err(|err| map_schema_wire_error(schema, domain, err))
}

#[derive(linqr::Queryable, Clone)]
struct RelationKey {
    key: String,
    position: u64,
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

// Wire questions return presented values. Only expose the permitted key to
// the local relationship, preserving the original parent spelling and order.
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
    let request = WireQuery {
        select: Some(vec![field.into()]),
        take: clause.wire_query.take.or(Some(budget)),
        ..clause.wire_query.clone()
    };
    let WireResponse::Rows(values) = ask_rows(permit, children, &request, domain, C::schema())?
    else {
        return Err(S2Error::Query {
            domain: domain.into(),
            message: "Expected related rows".into(),
            hint: "Use a nested row filter.".into(),
        });
    };
    let right: Vec<_> = values
        .into_iter()
        .filter_map(|row| {
            let key = match &row[field] {
                Value::String(s) if field == "service_id" => s.to_ascii_lowercase(),
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return None,
            };
            Some(RelationKey { key, position: 0 })
        })
        .collect();
    let left: Vec<_> = parents
        .iter()
        .enumerate()
        .map(|(position, row)| RelationKey {
            key: key(row),
            position: position as u64,
        })
        .collect();
    let (outer, inner) = locally((&left, &right), budget);
    let matches = if clause.negated {
        outer.without(inner.on(|p, c| p.key == c.key)).all()
    } else {
        outer.with(inner.on(|p, c| p.key == c.key)).all()
    }
    .map_err(|err| S2Error::Query {
        domain: domain.into(),
        message: err.to_string(),
        hint: "Reduce join inputs.".into(),
    })?;
    Ok(matches
        .into_iter()
        .map(|row| parents[row.position as usize].clone())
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

fn hide_projection_only(schema: &mut Value, hidden: &[String]) {
    match schema {
        Value::Object(map) => {
            for (name, child) in map {
                if name == "properties"
                    && let Some(fields) = child.as_object_mut()
                {
                    fields.retain(|key, _| !hidden.contains(key));
                }
                if matches!(name.as_str(), "enum" | "required")
                    && let Some(fields) = child.as_array_mut()
                {
                    fields.retain(|key| !hidden.iter().any(|field| key == field));
                }
                hide_projection_only(child, hidden);
            }
        }
        Value::Array(items) => {
            for item in items {
                hide_projection_only(item, hidden);
            }
        }
        _ => {}
    }
}

impl S2Engine {
    /// Describe the same permitted question that this request can execute.
    pub fn describe_tool(&self, domain: CanonicalDomain) -> Option<Value> {
        self.describe_tool_for_entity(domain.name())
    }

    pub(super) fn permitted_tool<T: Queryable>(&self, domain: CanonicalDomain, entity: &str) -> Value {
        let permit = permit_for_ring::<T>(domain, self.caller_ring, &self.policy());
        let mut tool = permit.answers(DEFAULT_WIRE_LIMITS).describe_tool(entity);
        if self.caller_ring != TrustRing::Local {
            // Projection-only fields are masked and must not be advertised as operands.
            let hidden: Vec<_> = tool["inputSchema"]["x-linqr-entity"]["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, field)| field["x-linqr-usages"] == serde_json::json!(["project"]))
                .map(|(name, _)| name.clone())
                .collect();
            if !hidden.is_empty() {
                hide_projection_only(&mut tool, &hidden);
            }
        }
        tool
    }

    /// Compact index for tools/list. Expand individual schemas on demand.
    pub fn wire_domains(&self) -> Vec<&'static str> {
        let policy = self.policy();
        CanonicalDomain::ALL
            .iter()
            .copied()
            .filter(|&d| {
                schema_for_domain(d).is_some()
                    && self.caller_ring != TrustRing::Off
                    && (d == CanonicalDomain::Capabilities
                        || policy
                            .effective_ceiling(
                                &format!("system.telemetry.{}", d.name()),
                                PolicyVerb::Read,
                                self.caller_read_only,
                            )
                            .allows(self.caller_ring))
            })
            .map(|d| d.name())
            .collect()
    }

    /// The field catalog and the wire schema are built from the same caller grants.
    pub fn permitted_domain(&self, domain: CanonicalDomain) -> s2_spec::DomainDescriptor {
        self.domain_from_tool(domain, self.describe_tool(domain).as_ref())
    }

    fn domain_from_tool(
        &self,
        domain: CanonicalDomain,
        tool: Option<&Value>,
    ) -> s2_spec::DomainDescriptor {
        let mut desc = s2_spec::describe_domain(domain, &self.adapter_info());
        if let Some(tool) = tool {
            let schema = &tool["inputSchema"]["x-linqr-entity"];
            desc.fields
                .retain(|field| schema["properties"].get(&field.name).is_some());
            desc.json_schema = schema.clone();
            if desc.fields.is_empty() {
                desc.examples.clear();
                desc.sub_collections.clear();
            }
        }
        desc
    }

    pub fn discover_domain(&self, domain: CanonicalDomain) -> Result<Value, serde_json::Error> {
        let tool = self.describe_tool(domain);
        let mut value = serde_json::to_value(S2Response::DescribeDomain(
            self.domain_from_tool(domain, tool.as_ref()),
        ))?;
        if let Some(tool) = tool {
            value["wire_tool"] = tool;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn describe_tool_for_entity_covers_typed_namespaces_and_respects_caller_ring() {
        let engine = S2Engine::new(Arc::new(crate::FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(s2_spec::PolicyPosture::OpenLanRead));
        let lan = engine.for_caller(TrustRing::Lan, true);
        let registered = engine.codec_descriptor().entities;
        assert_eq!(registered.len(), 41);
        for item in registered {
            let name = &item.name;
            let local = engine.describe_tool_for_entity(name).unwrap_or_else(|| panic!("{name}"));
            let props = &local["inputSchema"]["x-linqr-entity"]["properties"];
            assert!(props.is_object(), "{name}");
        }
        assert!(lan.describe_tool_for_entity("system.packages").is_some());
        assert!(lan.describe_tool_for_entity("system.display.capture").is_none());
        assert!(lan.describe_tool_for_entity("system.clipboard.mime").is_none());
        assert!(lan.describe_tool_for_entity("system.audio.devices.recording").is_none());
        assert!(lan.permitted_codec_descriptor().entities.iter().any(|e|
            e.name == "system.clipboard.mime" && e.columns.is_empty()
        ));
        let processes = lan.describe_tool_for_entity("processes").unwrap();
        assert!(!processes.to_string().contains("exe_path"));
        // Exercise the namespace guard with a projection-only column.
        let typed = lan.permitted_tool::<s2_spec::ProcessRecord>(
            CanonicalDomain::Capabilities, "system.test.processes",
        );
        assert!(typed["inputSchema"]["x-linqr-entity"]["properties"]["id"].is_object());
        assert!(!typed.to_string().contains("exe_path"));
        assert_eq!(lan.describe_tool_for_entity("packages"), lan.describe_tool_for_entity("system.packages"));
        assert!(lan.describe_tool_for_entity("unknown.entity").is_none());
    }

    #[test]
    fn schema_examples_use_v1_s2_routes_exclusively() {
        let adapter = S2Engine::new(Arc::new(crate::FixtureAdapter)).adapter_info();
        for &domain in CanonicalDomain::ALL {
            for example in s2_spec::describe_domain(domain, &adapter).examples {
                let command = example.cli.strip_prefix("s2 ").unwrap();
                if command.ends_with("--dry-run") {
                    let body = example.web.strip_prefix("POST /api/v1/s2 ").unwrap();
                    assert_eq!(serde_json::from_str::<Value>(body).unwrap()["c"], command);
                } else {
                    assert_eq!(example.web, format!("GET /api/v1/s2?c={}", command.replace(' ', "%20")));
                }
            }
        }
    }

    #[test]
    fn caller_permit_applies_to_batch_describe() {
        let engine = S2Engine::new(Arc::new(crate::FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        let lan = engine.for_caller(TrustRing::Lan, true);
        let batch = lan
            .execute_command(crate::S2Command::Batch {
                mode: crate::BatchMode::Concurrent,
                clauses: vec![crate::S2Command::DescribeDomain(CanonicalDomain::Processes)],
            })
            .unwrap();
        let S2Response::Batch { results, .. } = batch else {
            panic!("expected batch");
        };
        let desc = serde_json::to_value(&results[0]).unwrap();
        assert!(desc["json_schema"]["properties"]["id"].is_object());
        assert!(!desc.to_string().contains("exe_path"));
    }

    #[test]
    fn describe_omits_denied_fields_for_lan_ring() {
        let engine = S2Engine::new(Arc::new(crate::FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        let lan = engine.for_caller(TrustRing::Lan, true);
        let domain = CanonicalDomain::Services;
        let allowed = lan.discover_domain(domain).unwrap();
        assert!(allowed["json_schema"]["properties"]["status"].is_object());
        assert!(!allowed.to_string().contains("binary_path"));
        assert!(
            !lan.permitted_codec_descriptor()
                .entities
                .iter()
                .find(|entity| entity.name == "services")
                .unwrap()
                .columns
                .iter()
                .any(|column| column.name == "account")
        );
        assert!(
            engine
                .discover_domain(domain)
                .unwrap()
                .to_string()
                .contains("binary_path")
        );
        assert!(
            engine
                .for_caller(TrustRing::Off, true)
                .permitted_domain(domain)
                .fields
                .is_empty()
        );
    }
}

#[cfg(test)]
mod tracing_tests {
    use super::*;
    use crate::{FixtureAdapter, PlatformAdapter};
    use std::sync::{Arc, Mutex};
    use tracing::{
        Event, Metadata, Subscriber,
        field::{Field, Visit},
        span::{Attributes, Id, Record},
    };

    #[derive(Default, Clone)]
    struct Capture(Arc<Mutex<String>>);
    impl Visit for Capture {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            use std::fmt::Write;
            writeln!(self.0.lock().unwrap(), "{}={value:?}", field.name()).unwrap();
        }
    }
    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, attrs: &Attributes<'_>) -> Id {
            attrs.record(&mut self.clone());
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, values: &Record<'_>) {
            values.record(&mut self.clone());
        }
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            event.record(&mut self.clone());
        }
    }

    #[test]
    fn tracing_monitor_records_timing_and_never_logs_row_payloads() {
        const SECRET: &str = "SENTINEL_SECRET_9941";
        let mut rows = FixtureAdapter.services(None).unwrap();
        rows[0].binary_path = SECRET.into();
        let capture = Capture::default();
        let domain = CanonicalDomain::Services;
        let policy = CapabilityPolicy::for_posture(s2_spec::PolicyPosture::OpenLanRead);
        let query = |ring, request: &WireQuery| {
            ask_rows(
                permit_for_ring(domain, ring, &policy),
                &rows,
                request,
                domain.name(),
                s2_spec::ServiceRecord::schema(),
            )
        };
        tracing::subscriber::with_default(capture.clone(), || {
            let normal = query(TrustRing::Local, &WireQuery::default()).unwrap();
            assert!(
                matches!(normal,WireResponse::Rows(values) if values[0]["binary_path"]==SECRET)
            );
            query(TrustRing::Lan, &WireQuery::default()).unwrap();
            let denied = WireQuery::try_from(serde_json::json!({
                "filter":{"field":"binary_path","op":"eq","value":SECRET}
            }))
            .unwrap();
            assert!(query(TrustRing::Lan, &denied).is_err());
        });
        let log = capture.0.lock().unwrap();
        assert!(log.contains("linqr.start"));
        assert!(log.contains("domain=") && log.contains("services"));
        assert_eq!(log.matches("elapsed_us=").count(), 3);
        assert!(log.contains("output_rows=") && log.contains("error_kind="));
        assert!(log.contains("wire"));
        assert!(!log.contains(SECRET));
    }
}

#[cfg(test)]
mod analytics_tests {
    use super::*;
    use crate::FixtureAdapter;
    use serde_json::json;
    use std::sync::Arc;

    fn fixture() -> S2Engine {
        S2Engine::new(Arc::new(FixtureAdapter))
    }

    fn process_ids(cmd: &str) -> Vec<Value> {
        let S2Response::QueryResult { rows, .. } = fixture().execute_str(cmd).unwrap() else {
            panic!("expected process rows");
        };
        rows.into_iter().map(|row| row["id"].clone()).collect()
    }

    #[test]
    fn having_processes_with_listening_sockets_via_native_join() {
        let ids = process_ids("processes having sockets where state = listen");
        let listeners = fixture()
            .execute_str("sockets where state = listen")
            .unwrap();
        let S2Response::QueryResult { rows, .. } = listeners else {
            panic!("expected socket rows")
        };
        assert!(!ids.is_empty());
        assert!(
            ids.iter()
                .all(|pid| rows.iter().any(|row| row["pid"] == *pid))
        );
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    }

    #[test]
    fn having_without_negated_semi_join() {
        let pid = process_ids("processes having sockets where state = listen")[0].clone();
        let yes = process_ids(&format!("processes having sockets where pid = {pid}"));
        let no = process_ids(&format!("processes without sockets where pid = {pid}"));
        assert_eq!(yes, [pid]);
        let all = process_ids("processes");
        assert_eq!(
            process_ids("processes without sockets where pid > 0 and pid < 1"),
            all
        );
        assert!(no.iter().all(|id| !yes.contains(id)));
        assert_eq!(yes.len() + no.len(), all.len());
    }

    #[test]
    fn related_sources_respect_caller_grants() {
        let e = fixture();
        assert!(
            e.execute_str("services having processes where id > 0")
                .is_ok()
        );
        e.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        assert!(matches!(
            e.for_caller(TrustRing::Lan, true)
                .execute_str("services having processes where exe_path = probe"),
            Err(S2Error::Query { .. })
        ));
    }

    #[test]
    fn join_budget_overflow_returns_clean_query_error() {
        assert!(
            matches!(join_budget("processes.sockets", DEFAULT_WIRE_LIMITS.max_take, 1),
            Err(S2Error::Query { message, .. }) if message.contains("budget"))
        );
    }

    #[test]
    fn query_group_by_and_aggregate_on_processes() {
        let engine = fixture();
        let command = r#"processes groupby status aggregate '{"n":{"op":"count"},"total":{"op":"sum","field":"working_set_mb"},"average":{"op":"avg","field":"working_set_mb"},"smallest":{"op":"min","field":"working_set_mb"},"largest":{"op":"max","field":"working_set_mb"}}'"#;
        let S2Response::QueryResult {
            rows,
            applied_wire_query,
            ..
        } = engine.execute_str(command).unwrap()
        else {
            panic!("expected groups")
        };
        assert!(!rows.is_empty());
        assert_eq!(applied_wire_query.group_by.unwrap(), ["status"]);
        let source = engine.adapter().processes().unwrap();
        for group in &rows {
            let members: Vec<_> = source
                .iter()
                .filter(|r| serde_json::to_value(r.status).unwrap() == group["status"])
                .map(|r| r.working_set_mb)
                .collect();
            assert!(!members.is_empty(), "{group}");
            assert_eq!(group["n"], members.len());
            let total = members.iter().sum::<u64>();
            assert_eq!(group["total"].as_f64(), Some(total as f64));
            assert_eq!(
                group["average"].as_f64(),
                Some(total as f64 / members.len() as f64)
            );
            assert_eq!(
                group["smallest"].as_f64(),
                Some(*members.iter().min().unwrap() as f64)
            );
            assert_eq!(
                group["largest"].as_f64(),
                Some(*members.iter().max().unwrap() as f64)
            );
        }
        assert!(
            engine
                .execute_str("processes group_by status aggregate count")
                .is_ok()
        );
    }

    #[test]
    fn query_per_group_top_k_on_processes() {
        let engine = fixture();
        let S2Response::QueryResult { rows, .. } = engine
            .execute_str("processes per_group status orderby working_set_mb desc take 1")
            .unwrap()
        else {
            panic!("expected top rows")
        };
        let source = engine.adapter().processes().unwrap();
        let mut seen = HashSet::new();
        for row in &rows {
            assert!(seen.insert(row["status"].to_string()));
            let max = source
                .iter()
                .filter(|r| serde_json::to_value(r.status).unwrap() == row["status"])
                .map(|r| r.working_set_mb)
                .max()
                .unwrap();
            assert_eq!(row["working_set_mb"], max);
        }
        assert_eq!(
            seen.len(),
            source
                .iter()
                .map(|r| serde_json::to_string(&r.status).unwrap())
                .collect::<HashSet<_>>()
                .len()
        );
    }

    #[test]
    fn cursor_pagination_walks_all_rows_without_duplicates() {
        let engine = fixture();
        let mut ids = Vec::new();
        let mut suffix = "page".to_owned();
        loop {
            let S2Response::QueryPage {
                rows,
                next_cursor,
                has_more,
                ..
            } = engine
                .execute_str(&format!("services orderby id take 1 {suffix}"))
                .unwrap()
            else {
                panic!("expected page")
            };
            assert_eq!(rows.len(), 1);
            let id = rows[0]["id"].as_str().unwrap().to_owned();
            assert!(ids.last().is_none_or(|previous| *previous < id));
            ids.push(id);
            assert_eq!(has_more, next_cursor.is_some());
            let Some(cursor) = next_cursor else { break };
            suffix = format!("cursor {cursor}");
        }
        let mut expected: Vec<_> = engine
            .adapter()
            .services(None)
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        expected.sort_unstable();
        assert_eq!(ids, expected);
        assert!(ids.len() > 1);
    }

    #[test]
    fn paged_response_serializes_without_serde_kind_collision() {
        let request =
            WireQuery::try_from(json!({"order_by":[{"field":"id"}],"page":true,"take":1})).unwrap();
        let response = fixture()
            .execute_wire_query(CanonicalDomain::Services, request, None)
            .unwrap();
        let raw = serde_json::to_string(&response).unwrap();
        assert_eq!(raw.matches("\"kind\":").count(), 1);
        assert_eq!(serde_json::from_str::<S2Response>(&raw).unwrap(), response);
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["kind"], "query_page");
        assert_eq!(value["has_more"], true);
        assert!(value["next_cursor"].is_string());
    }
}
