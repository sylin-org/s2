use super::*;

impl S2Engine {
    pub(super) fn run_runtime(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        match path.canonical.as_str() {
            "system.session.lock" => self.adapter.session_lock(dry),
            "system.substrate.restart" => self.adapter.substrate_restart(dry),
            _ => return self.run_service(path, args, dry),
        }
        .map(S2Response::NamespaceReceipt)
        .map_err(|e| self.enrich_capability_unavailable(e))
    }

    pub(super) fn read_runtime(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            having,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.service.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let mut rows = self.adapter.services(None)?;
                if let Some(h) = having
                    && h.subcollection
                        .eq_ignore_ascii_case("system.service/k.dependencies")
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
                        "system.process.inventory",
                        PolicyVerb::Read,
                        ring,
                        self.caller_read_only,
                    )?;
                    rows = correlate(
                        rows,
                        |s| s.pid.map(|pid| pid.to_string()).unwrap_or_default(),
                        &self.adapter.processes()?,
                        permit_for_ring(ResourcePath::PROCESS_INVENTORY, ring, &policy),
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
            "system.process.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let mut rows = self.adapter.processes()?;
                if let Some(h) = having {
                    self.check_policy(
                        "system.network.socket.inventory",
                        PolicyVerb::Read,
                        ring,
                        self.caller_read_only,
                    )?;
                    rows = correlate(
                        rows,
                        |p| p.id.to_string(),
                        &self.adapter.sockets()?,
                        permit_for_ring(ResourcePath::NETWORK_SOCKET_INVENTORY, ring, &policy),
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
            "system.service/k.dependencies" => {
                let mut d = self.adapter.service_dependencies()?;
                d.retain(|r| Some(&r.service_id) == path.item_key.as_ref());
                rows(self.caller_ring, path, &d, q, details)
            }
            "system.session.inventory" => rows(
                self.caller_ring,
                path,
                &self.adapter.session_overview()?.sessions,
                q,
                details,
            ),
            "system.substrate.uptime" => value(path, json!(self.substrate_info().uptime_secs)),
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
                value(
                    path,
                    if name.ends_with("uptime") {
                        json!(entry.map(|e| e.uptime_secs).or(s.uptime_secs))
                    } else {
                        json!(entry.map_or(s.locked, |e| e.locked))
                    },
                )
            }
            "system.substrate" => self.execute_substrate_get(path),
            _ => Err(err(path, "Unsupported read")),
        }
    }
    pub(crate) fn execute_session_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let overview = self
            .adapter
            .session_overview()
            .map_err(|e| self.enrich_capability_unavailable(e))?;

        let backend = self
            .adapter
            .namespace_capabilities()
            .into_iter()
            .find(|d| d.namespace == "system.session")
            .map(|d| d.backend)
            .unwrap_or_else(|| self.adapter.info().adapter_id);

        if path.canonical == "system.session" {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert(
                "active_count".into(),
                serde_json::json!(overview.active_count),
            );
            entries.insert(
                "primary_user".into(),
                serde_json::json!(overview.primary_user),
            );
            entries.insert(
                "uptime_secs".into(),
                serde_json::json!(overview.uptime_secs),
            );
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(overview.uptime_secs.map(s2_spec::format_uptime_compact)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(overview.started_at_ms),
            );
            entries.insert("locked".into(), serde_json::json!(overview.locked));
            entries.insert(
                "lock_supported".into(),
                serde_json::json!(overview.lock_supported),
            );
            entries.insert("sessions".into(), serde_json::json!(overview.sessions));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        } else {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert(
                "active".into(),
                serde_json::json!(overview.active_count > 0),
            );
            entries.insert(
                "active_count".into(),
                serde_json::json!(overview.active_count),
            );
            entries.insert("user".into(), serde_json::json!(overview.primary_user));
            entries.insert(
                "uptime_secs".into(),
                serde_json::json!(overview.uptime_secs),
            );
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(overview.uptime_secs.map(s2_spec::format_uptime_compact)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(overview.started_at_ms),
            );
            entries.insert("locked".into(), serde_json::json!(overview.locked));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        }
    }

    fn execute_substrate_get(&self, path: &NamespacePath) -> Result<S2Response, S2Error> {
        let info = self.substrate_info();
        let backend = self.adapter.info().adapter_id;
        if path.canonical == "system.substrate" {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("version".into(), serde_json::json!(info.version));
            entries.insert("pid".into(), serde_json::json!(info.pid));
            entries.insert("uptime_secs".into(), serde_json::json!(info.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(s2_spec::format_uptime_compact(info.uptime_secs)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(info.started_at_ms),
            );
            entries.insert(
                "init_supervisor".into(),
                serde_json::json!(info.init_supervisor),
            );
            entries.insert("binary_path".into(), serde_json::json!(info.binary_path));
            entries.insert(
                "restart_supported".into(),
                serde_json::json!(info.restart_supported),
            );
            entries.insert("elevation".into(), serde_json::json!(info.elevation));
            entries.insert("caller_user".into(), serde_json::json!(info.caller_user));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        } else {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert("uptime_secs".into(), serde_json::json!(info.uptime_secs));
            entries.insert(
                "uptime_human".into(),
                serde_json::json!(s2_spec::format_uptime_compact(info.uptime_secs)),
            );
            entries.insert(
                "started_at_ms".into(),
                serde_json::json!(info.started_at_ms),
            );
            entries.insert("pid".into(), serde_json::json!(info.pid));
            entries.insert("version".into(), serde_json::json!(info.version));
            Ok(S2Response::NamespaceRead(NamespaceReadReport {
                namespace: path.canonical.clone(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Public,
                backend,
                value: NamespaceValue::Subtree { entries },
            }))
        }
    }

    pub(crate) fn run_service(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        if !args.is_empty() {
            return Err(err(path, "Service actions accept only --dry-run"));
        }

        let id = path.item_key.as_deref().ok_or_else(|| missing(path))?;
        let verb = s2_spec::ServiceVerb::parse(path.member.as_deref().unwrap_or_default())
            .ok_or_else(|| err(path, "Unknown action"))?;
        let mut receipt = self.adapter.service_verb(id, verb, dry)?;
        self.enrich_receipt_horizontal_routes(id, &mut receipt);
        Ok(S2Response::Mutation(receipt))
    }
}
