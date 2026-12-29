use super::*;

impl S2Engine {
    pub(super) fn read_meta(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.metric.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let rows = self.adapter.metrics()?;
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::signals_and_streams,
                    &rows,
                    query,
                    details,
                )
            }
            "system.capability" | "system.capability.inventory" => self.catalog_read(
                path,
                q.unwrap_or_default(),
                details,
                self.caller_ring,
                self.caller_read_only,
            ),
            "system.condition.inventory" => rows(
                self.caller_ring,
                path,
                &conditions::observe(self.adapter.as_ref()),
                q,
                details,
            ),
            "system.diagnostics" => {
                let rows = self.adapter.diagnostics()?;
                finish_typed_wire_query(
                    self.caller_ring,
                    &path.canonical,
                    "Capability Collection",
                    s2_spec::DiagnosticReading::schema(),
                    &rows,
                    q.unwrap_or_default(),
                    details,
                )
            }

            _ => Err(err(path, "Unsupported read")),
        }
    }
    /// Returns all host capability namespace descriptors reconciled against active capability
    /// policy, caller trust ring, read-only clamp, read-only `setup plan` prerequisites,
    /// and adapter hardware/session cues.
    pub fn reconciled_capabilities(
        &self,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Vec<NamespaceDescriptor> {
        let policy = self.policy();
        let setup = self.setup_check(None).ok();
        let providers = descriptors(&self.adapter.namespace_capabilities());
        let mut catalog = reconcile_namespace_descriptors(
            providers,
            &policy,
            setup.as_ref(),
            caller_ring,
            read_only,
        );
        self.observations.decorate(&mut catalog);
        catalog
    }

    /// Returns a single reconciled [`NamespaceDescriptor`] for `path`, if registered on this host.
    pub fn reconciled_capability_descriptor(
        &self,
        path: &NamespacePath,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Option<NamespaceDescriptor> {
        let lookup_key = Catalog::resolve(path)
            .map(|n| n.path)
            .unwrap_or_else(|| path.collection.as_deref().unwrap_or(&path.canonical));
        self.reconciled_capabilities(caller_ring, read_only)
            .into_iter()
            .find(|d| d.namespace.eq_ignore_ascii_case(lookup_key))
    }

    /// Cold descriptor for a single Tier-0 `system.*` capability namespace path for the current caller.
    pub fn describe_namespace(&self, path: &NamespacePath) -> Result<NamespaceDescriptor, S2Error> {
        self.describe_namespace_for_caller(path, self.caller_ring, self.caller_read_only)
    }

    /// Reconciled descriptor for a single Tier-0 `system.*` capability namespace path evaluated
    /// for an explicit `caller_ring` and `read_only` daemon posture.
    pub fn describe_namespace_for_caller(
        &self,
        path: &NamespacePath,
        caller_ring: TrustRing,
        read_only: bool,
    ) -> Result<NamespaceDescriptor, S2Error> {
        if let Some(mut desc) = self.reconciled_capability_descriptor(path, caller_ring, read_only)
        {
            desc.actions = self.actions_for(
                path,
                caller_ring,
                read_only,
                &self.adapter.namespace_capabilities(),
            );
            return Ok(desc);
        }
        Err(
            self.enrich_capability_unavailable(S2Error::CapabilityUnavailable {
                namespace: path.canonical.clone(),
                host: self.host_label(),
                reason: format!(
                    "capability `{}` is not registered on this host",
                    path.canonical
                ),
                siblings: Vec::new(),
            }),
        )
    }

    fn catalog_read(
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
                        count: Catalog::nodes().count() as u64,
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
            return self.value(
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
        self.leaf(path, "system.capability", select_item(path, &rows)?)
    }

    pub(super) fn catalog_for_caller(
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

    pub(crate) fn catalog_sample(
        &self,
        details: bool,
        ring: TrustRing,
        read_only: bool,
    ) -> (
        Vec<s2_spec::NamespaceCapabilityRow>,
        Option<s2_spec::PowerTelemetry>,
    ) {
        let nodes = descriptors(&self.adapter.namespace_capabilities());
        let mut nodes = reconcile_namespace_descriptors(
            nodes,
            &self.policy(),
            self.setup_check(None).ok().as_ref(),
            ring,
            read_only,
        );
        self.observations.decorate(&mut nodes);
        let power = details
            .then(|| self.inventory_evidence(&mut nodes, ring, read_only))
            .flatten();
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
}

/// Bind a single declaration to live evidence without probing setup on a read.
fn descriptor(n: &ResourceNode, providers: &[NamespaceDescriptor]) -> NamespaceDescriptor {
    let contract = n.provider;
    let provider = providers
        .iter()
        .find(|p| p.namespace == n.path)
        .or_else(|| {
            let source = contract.inherits_from?;
            providers.iter().find(|p| p.namespace == source)
        });
    let mut d = s2_spec::context::meta::resource_descriptor(
        n.path,
        provider.map_or_else(
            || {
                if contract.required_feature == Some("media") {
                    "s2/media"
                } else {
                    "s2/observation"
                }
            },
            |p| p.backend.as_str(),
        ),
    );
    if let Some(p) = provider {
        d.availability = p.availability.clone();
        if p.access == s2_spec::NamespaceAccess::Ro && d.access == s2_spec::NamespaceAccess::Rw {
            d.access = s2_spec::NamespaceAccess::Ro;
        }
        if p.namespace == n.path {
            d.item_properties = p.item_properties.clone();
        }
    } else if contract.require_explicit_provider {
        d.availability.implemented = false;
        d.availability.unavailable_reason = Some(format!("No provider for {}", n.path));
    }
    d
}
pub(crate) fn descriptors(providers: &[NamespaceDescriptor]) -> Vec<NamespaceDescriptor> {
    Catalog::nodes().map(|n| descriptor(n, providers)).collect()
}
impl S2Engine {
    pub(super) fn read_report(
        &self,
        path: &NamespacePath,
        value: NamespaceValue,
    ) -> Result<S2Response, S2Error> {
        let n = Catalog::resolve(path).ok_or_else(|| err(path, "Unknown resource"))?;
        // Built-in summaries have no native descriptor to discover.
        let d = if n.provider.require_explicit_provider {
            descriptor(n, &self.adapter.namespace_capabilities())
        } else {
            descriptor(n, &[])
        };
        Ok(S2Response::NamespaceRead(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: d.kind,
            access: d.access,
            sensitivity: d.sensitivity,
            backend: d.backend,
            value,
        }))
    }
}

pub(crate) fn hide_projection_only(schema: &mut Value, hidden: &[String]) {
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
    pub fn describe_tool(&self, domain: ResourcePath) -> Option<Value> {
        self.describe_tool_for_entity(domain.name())
    }

    /// Compact index for tools/list. Expand individual schemas on demand.
    pub fn wire_resources(&self) -> Vec<&'static str> {
        let policy = self.policy();
        Catalog::nodes()
            .filter(|n| {
                n.schema.is_some()
                    && !n.path.contains("/k.")
                    && n.verbs.contains(&PolicyVerb::Read)
                    && policy
                        .effective_ceiling(n.path, PolicyVerb::Read, self.caller_read_only)
                        .allows(self.caller_ring)
            })
            .map(|n| n.path)
            .collect()
    }

    /// The field catalog and the wire schema are built from the same caller grants.
    fn actions_for(
        &self,
        path: &NamespacePath,
        ring: TrustRing,
        read_only: bool,
        providers: &[NamespaceDescriptor],
    ) -> Vec<s2_spec::VerbDescriptor> {
        use s2_spec::catalog::TargetCardinality;
        if path.member.is_some() {
            return vec![];
        }
        let subject = path.collection.as_deref().unwrap_or(&path.canonical);
        let policy = self.policy();
        let mut actions = s2_spec::declared_actions(subject, path.item_key.is_some());
        for verb in &mut actions {
            let binding = Catalog::binding(subject, verb.cardinality.unwrap(), &verb.verb)
                .expect("declared action");
            let target = binding.target(path).expect("validated selector");
            verb.action = Some(target.canonical.clone());
            let source = binding.cardinality == TargetCardinality::Selection;
            let supported = |name: &str| {
                let d = descriptor(Catalog::lookup(name).expect("catalog node"), providers);
                d.availability.implemented
                    && d.availability.hardware_present != Some(false)
                    && d.availability.session_available != Some(false)
            };
            verb.provider_supported =
                Some(supported(binding.action) && (!source || supported(subject)));
            verb.caller_permitted = Some(
                ring != TrustRing::Lan
                    && policy
                        .check(&target.canonical, PolicyVerb::Run, ring, read_only)
                        .is_ok()
                    && (!source
                        || policy
                            .check(subject, PolicyVerb::Read, ring, read_only)
                            .is_ok()),
            );
        }
        actions
    }
    pub fn permitted_domain(&self, domain: ResourcePath) -> s2_spec::DomainDescriptor {
        self.domain_from_tool(domain, self.describe_tool(domain).as_ref())
    }

    fn domain_from_tool(
        &self,
        domain: ResourcePath,
        tool: Option<&Value>,
    ) -> s2_spec::DomainDescriptor {
        let mut desc = s2_spec::describe_domain(domain, &self.adapter_info());
        let providers = self.adapter.namespace_capabilities();
        desc.backend = descriptor(domain.node(), &providers).backend;
        if let Ok(path) = NamespacePath::parse(domain.name()) {
            desc.verbs =
                self.actions_for(&path, self.caller_ring, self.caller_read_only, &providers);
        }
        if tool.is_none() && domain.node().schema.is_some() {
            desc.fields.clear();
            desc.sub_collections.clear();
            desc.json_schema = Value::Null;
        }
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

    pub fn discover_domain(&self, domain: ResourcePath) -> Result<Value, serde_json::Error> {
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
        let engine = S2Engine::isolated(Arc::new(crate::FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        let lan = engine.for_caller(TrustRing::Lan, true);
        let registered = engine.codec_descriptor().entities;
        assert_eq!(
            registered.len(),
            Catalog::nodes().filter(|n| n.schema.is_some()).count()
        );
        for item in registered {
            let name = &item.name;
            let local = engine
                .describe_tool_for_entity(name)
                .unwrap_or_else(|| panic!("{name}"));
            let props = &local["inputSchema"]["x-linqr-entity"]["properties"];
            assert!(props.is_object(), "{name}");
        }
        assert!(
            lan.describe_tool_for_entity("system.package.inventory")
                .is_some()
        );
        assert!(
            lan.describe_tool_for_entity("system.display.capture")
                .is_none()
        );
        assert!(
            lan.describe_tool_for_entity("system.clipboard.formats")
                .is_none()
        );
        assert!(
            lan.describe_tool_for_entity("system.audio.recording.inventory")
                .is_none()
        );
        assert!(
            lan.permitted_codec_descriptor()
                .entities
                .iter()
                .any(|e| e.name == "system.clipboard.formats" && e.columns.is_empty())
        );
        let processes = lan
            .describe_tool_for_entity("system.process.inventory")
            .unwrap();
        assert!(!processes.to_string().contains("exe_path"));
        // Exercise the namespace guard with a projection-only column.
        let typed = lan
            .describe_tool_for_entity("system.process.inventory")
            .unwrap();
        assert!(typed["inputSchema"]["x-linqr-entity"]["properties"]["id"].is_object());
        assert!(!typed.to_string().contains("exe_path"));
        assert_eq!(
            lan.describe_tool_for_entity("package.inventory"),
            lan.describe_tool_for_entity("system.package.inventory")
        );
        assert!(lan.describe_tool_for_entity("unknown.entity").is_none());
    }

    #[test]
    fn schema_examples_use_v1_s2_routes_exclusively() {
        let adapter = S2Engine::isolated(Arc::new(crate::FixtureAdapter)).adapter_info();
        for domain in ResourcePath::all() {
            for example in s2_spec::describe_domain(domain, &adapter).examples {
                let command = example.cli.strip_prefix("s2 ").unwrap();
                assert_eq!(
                    example.web,
                    format!("GET /api/v1/s2?c={}", command.replace(' ', "%20"))
                );
            }
        }
    }

    #[test]
    fn caller_permit_applies_to_batch_describe() {
        let engine = S2Engine::isolated(Arc::new(crate::FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        let lan = engine.for_caller(TrustRing::Lan, true);
        let batch = lan
            .execute_command(crate::S2Command::Batch {
                mode: crate::BatchMode::Concurrent,
                clauses: vec![crate::S2Command::DescribeDomain(
                    ResourcePath::PROCESS_INVENTORY,
                )],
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
        let engine = S2Engine::isolated(Arc::new(crate::FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        let lan = engine.for_caller(TrustRing::Lan, true);
        let domain = ResourcePath::SERVICE_INVENTORY;
        let allowed = lan.discover_domain(domain).unwrap();
        assert!(allowed["json_schema"]["properties"]["status"].is_object());
        assert!(!allowed.to_string().contains("binary_path"));
        assert!(
            !lan.permitted_codec_descriptor()
                .entities
                .iter()
                .find(|entity| entity.name == "system.service.inventory")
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
    use crate::{FixtureAdapter, RuntimeAdapter};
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
        // Tracing caches callsite interest globally, including across thread-local dispatches.
        if !crate::isolated_test::in_child(
            module_path!(),
            "tracing_monitor_records_timing_and_never_logs_row_payloads",
        ) {
            return;
        }
        const SECRET: &str = "SENTINEL_SECRET_9941";
        let mut rows = FixtureAdapter.services(None).unwrap();
        rows[0].binary_path = SECRET.into();
        let capture = Capture::default();
        let domain = ResourcePath::SERVICE_INVENTORY;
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
        assert!(log.contains("operation=") && log.contains("system.service.inventory"));
        assert_eq!(log.matches("linqr.finish").count(), 2);
        assert!(log.contains("elapsed") && log.contains("yielded="));
        assert!(log.contains("s2.query.rejected") && log.contains("access_denied"));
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
        S2Engine::isolated(Arc::new(FixtureAdapter))
    }

    fn process_ids(cmd: &str) -> Vec<Value> {
        let S2Response::QueryResult { rows, .. } = fixture().execute_str(cmd).unwrap() else {
            panic!("expected process rows");
        };
        rows.into_iter().map(|row| row["id"].clone()).collect()
    }

    #[test]
    fn having_processes_with_listening_sockets_via_native_join() {
        let ids =
            process_ids("system.process.inventory having socket.inventory where state = listen");
        let listeners = fixture()
            .execute_str("system.network.socket.inventory where state = listen")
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
        let pid =
            process_ids("system.process.inventory having socket.inventory where state = listen")[0]
                .clone();
        let yes = process_ids(&format!(
            "system.process.inventory having socket.inventory where pid = {pid}"
        ));
        let no = process_ids(&format!(
            "system.process.inventory without socket.inventory where pid = {pid}"
        ));
        assert_eq!(yes, [pid]);
        let all = process_ids("system.process.inventory");
        assert_eq!(
            process_ids(
                "system.process.inventory without socket.inventory where pid > 0 and pid < 1"
            ),
            all
        );
        assert!(no.iter().all(|id| !yes.contains(id)));
        assert_eq!(yes.len() + no.len(), all.len());
    }

    #[test]
    fn related_sources_respect_caller_grants() {
        let e = fixture();
        assert!(
            e.execute_str("system.service.inventory having process.inventory where id > 0")
                .is_ok()
        );
        e.set_policy(CapabilityPolicy::for_posture(
            s2_spec::PolicyPosture::OpenLanRead,
        ));
        assert!(
            e.for_caller(TrustRing::Lan, true)
                .execute_str("system.service.inventory having process.inventory where id > 0")
                .is_ok()
        );
        assert!(matches!(
            e.for_caller(TrustRing::Lan, true).execute_str(
                "system.service.inventory having process.inventory where exe_path = probe"
            ),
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
        let command = r#"system.process.inventory groupby status aggregate '{"n":{"op":"count"},"total":{"op":"sum","field":"working_set_mb"},"average":{"op":"avg","field":"working_set_mb"},"smallest":{"op":"min","field":"working_set_mb"},"largest":{"op":"max","field":"working_set_mb"}}'"#;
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
                .execute_str("system.process.inventory group_by status aggregate count")
                .is_ok()
        );
    }

    #[test]
    fn query_per_group_top_k_on_processes() {
        let engine = fixture();
        let S2Response::QueryResult { rows, .. } = engine
            .execute_str(
                "system.process.inventory per_group status orderby working_set_mb desc take 1",
            )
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
                .execute_str(&format!(
                    "system.service.inventory orderby id take 1 {suffix}"
                ))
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
            .execute_wire_query(ResourcePath::SERVICE_INVENTORY, request, None)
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
