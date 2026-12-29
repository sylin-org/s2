use crate::adapter::inspect_item;
use crate::{
    HostAuditBundle, S2Engine, S2Error, S2Response, capture_host_snapshot, collect_host_audit,
};
use s2_spec::ResourcePath as Resource;
use s2_spec::{
    DoctorReport, ExplainReport, ExplainStep, HostDiff, HostSnapshot, KoiRouteInfo,
    MutationReceipt, ServiceStatus, SocketState,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

impl S2Engine {
    pub(super) fn run_doctor(&self) -> Result<DoctorReport, S2Error> {
        Ok(collect_host_audit(self.adapter.as_ref())?.doctor)
    }

    pub(super) fn execute_explain(&self, target: &str) -> Result<S2Response, S2Error> {
        let trimmed = target.trim();
        let target_low = trimmed.to_ascii_lowercase();
        for domain in [
            "system.host.explain",
            "system.service.inventory",
            "system.process.inventory",
            "system.network.socket.inventory",
            "system.compute.memory.inventory",
            "system.storage.volume.inventory",
            "system.device.inventory",
        ] {
            self.check_policy(
                domain,
                s2_spec::PolicyVerb::Read,
                self.caller_ring,
                self.caller_read_only,
            )?;
        }
        let local = self.caller_ring == s2_spec::TrustRing::Local;
        let target_port = parse_target_port(trimmed).or_else(|| local_port(trimmed));
        let prefix_candidate = extract_prefix_candidate(trimmed);

        let koi_summary = self.koi_space_summary();
        // A daemon can answer explain without advertising any mesh space.
        let koi_raw = self.fleet.koi_explain(trimmed);
        let koi_connected = koi_summary.connected || koi_raw.is_some();

        let mut steps: Vec<ExplainStep> = Vec::new();
        let mut inspect_cmds: Vec<String> = Vec::new();
        let mut matched_ports: BTreeSet<u64> = BTreeSet::new();
        let mut match_terms: Vec<String> = Vec::new();
        push_unique_term(&mut match_terms, &target_low);
        if let Some(ref pref) = prefix_candidate {
            push_unique_term(&mut match_terms, pref);
        }
        if let Some(port) = target_port {
            matched_ports.insert(port);
        }

        let mut matched_routes: Vec<&KoiRouteInfo> = Vec::new();

        // 1. Horizontal axis (Koi, opportunistic)
        if !koi_connected {
            steps.push(ExplainStep {
                axis: "horizontal".into(),
                layer: "koi".into(),
                status: "unknown".into(),
                detail: "Local mesh router not detected; running host-only trace.".into(),
            });
        } else {
            for route in &koi_summary.local_routes {
                let route_port = local_port(&route.upstream);
                let route_matches = route.prefix.eq_ignore_ascii_case(&target_low)
                    || route.fqdn.eq_ignore_ascii_case(&target_low)
                    || (!target_low.is_empty()
                        && (route.prefix.to_ascii_lowercase().contains(&target_low)
                            || route.fqdn.to_ascii_lowercase().contains(&target_low)
                            || route.url.to_ascii_lowercase().contains(&target_low)))
                    || prefix_candidate
                        .as_deref()
                        .is_some_and(|p| route.prefix.eq_ignore_ascii_case(p))
                    || route_port.is_some_and(|p| matched_ports.contains(&p));

                if route_matches {
                    matched_routes.push(route);
                    if let Some(p) = route_port {
                        matched_ports.insert(p);
                    }
                    push_unique_term(&mut match_terms, &route.prefix.to_ascii_lowercase());
                    let route_target = if !route.url.is_empty() {
                        route.url.as_str()
                    } else {
                        route.fqdn.as_str()
                    };
                    steps.push(ExplainStep {
                        axis: "horizontal".into(),
                        layer: "koi.route".into(),
                        status: "ok".into(),
                        detail: format!(
                            "Route `{}` ({}) -> upstream `{}` (source: {}, loopback_only: {})",
                            route.prefix,
                            route_target,
                            if self.caller_ring == s2_spec::TrustRing::Lan {
                                "[redacted]"
                            } else {
                                &route.upstream
                            },
                            route.source,
                            route.loopback_only
                        ),
                    });
                }
            }

            let mut koi_explain_emitted = false;
            if let Some(val) = koi_raw {
                let mut endpoints = BTreeSet::new();
                collect_upstreams(&val, &mut endpoints, &mut match_terms);
                for port in endpoints {
                    matched_ports.insert(port);
                    steps.push(ExplainStep {
                        axis: "horizontal".into(),
                        layer: "koi.upstream".into(),
                        status: "ok".into(),
                        detail: format!("Route points to local port {port}"),
                    });
                    koi_explain_emitted = true;
                }

                if let Some(raw_steps) = val.get("steps").and_then(Value::as_array) {
                    for item in raw_steps {
                        let layer = item
                            .get("layer")
                            .or_else(|| item.get("stage"))
                            .or_else(|| item.get("component"))
                            .and_then(Value::as_str)
                            .unwrap_or("koi.explain");
                        let raw_status = item
                            .get("status")
                            .or_else(|| item.get("state"))
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        let detail = item
                            .get("detail")
                            .or_else(|| item.get("message"))
                            .or_else(|| item.get("summary"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if !detail.is_empty() {
                            steps.push(ExplainStep {
                                axis: "horizontal".into(),
                                layer: layer.to_owned(),
                                status: normalize_explain_status(raw_status).to_owned(),
                                detail: detail.to_owned(),
                            });
                            koi_explain_emitted = true;
                        }
                    }
                }

                if let Some(verdict) = val
                    .get("verdict")
                    .or_else(|| val.get("summary"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let status = val
                        .get("status")
                        .and_then(Value::as_str)
                        .map(normalize_explain_status)
                        .unwrap_or_else(|| infer_status_from_text(verdict));
                    steps.push(ExplainStep {
                        axis: "horizontal".into(),
                        layer: "koi.explain".into(),
                        status: status.to_owned(),
                        detail: verdict.to_owned(),
                    });
                    koi_explain_emitted = true;
                }
            }

            if matched_routes.is_empty() && !koi_explain_emitted {
                let space_label = if koi_summary.space_name.is_empty() {
                    "local"
                } else {
                    koi_summary.space_name.as_str()
                };
                steps.push(ExplainStep {
                    axis: "horizontal".into(),
                    layer: "koi.route".into(),
                    status: "missing".into(),
                    detail: format!(
                        "Connected to mesh space `{space_label}` ({}), but no published local route matched `{trimmed}`.",
                        koi_summary.koi_url
                    ),
                });
            }
        }

        // 2. Vertical axis (S² live host telemetry)
        let HostAuditBundle {
            facts,
            services,
            sockets,
            doctor,
            ..
        } = collect_host_audit(self.adapter.as_ref())?;
        let processes = self.adapter.processes().unwrap_or_default();

        let mut matched_pids: BTreeSet<u64> = BTreeSet::new();

        // First pass: name matches on services and processes
        let mut matched_service_ids: BTreeSet<String> = BTreeSet::new();
        for svc in &services {
            if matches_any_term(&svc.id, &match_terms)
                || matches_any_term(&svc.display_name, &match_terms)
                || (local && matches_any_term(&svc.binary_path, &match_terms))
            {
                matched_service_ids.insert(svc.id.clone());
                if let Some(pid) = svc.pid {
                    matched_pids.insert(pid);
                }
            }
        }

        let mut matched_process_ids: BTreeSet<u64> = BTreeSet::new();
        for proc in &processes {
            if matches_any_term(&proc.name, &match_terms)
                || (local && matches_any_term(&proc.exe_path, &match_terms))
                || matched_pids.contains(&proc.id)
            {
                matched_process_ids.insert(proc.id);
                matched_pids.insert(proc.id);
            }
        }

        // Listening sockets matched by expected port, correlated PID, or process name
        let matched_sockets: Vec<&s2_spec::SocketBinding> = sockets
            .iter()
            .filter(|sock| {
                sock.state == SocketState::listen
                    && (matched_ports.contains(&sock.port)
                        || sock.pid.is_some_and(|pid| matched_pids.contains(&pid))
                        || matches_any_term(&sock.process_name, &match_terms))
            })
            .collect();

        // Back-propagate socket PIDs to catch owning processes & services when traced by port/route
        for sock in &matched_sockets {
            if let Some(pid) = sock.pid {
                matched_pids.insert(pid);
            }
        }
        for svc in &services {
            if svc.pid.is_some_and(|pid| matched_pids.contains(&pid)) {
                matched_service_ids.insert(svc.id.clone());
            }
        }
        for proc in &processes {
            if matched_pids.contains(&proc.id) {
                matched_process_ids.insert(proc.id);
            }
        }

        let matched_services: Vec<&s2_spec::ServiceRecord> = services
            .iter()
            .filter(|s| matched_service_ids.contains(&s.id))
            .collect();
        let self_pid = u64::from(std::process::id());
        let self_owns_socket = matched_sockets.iter().any(|s| s.pid == Some(self_pid));
        let matched_processes: Vec<&s2_spec::ProcessRecord> = processes
            .iter()
            .filter(|p| {
                matched_process_ids.contains(&p.id)
                    && (p.id != self_pid || self_owns_socket || matched_process_ids.len() == 1)
            })
            .collect();

        let mut missing_expected_ports: Vec<u64> = Vec::new();
        for port in &matched_ports {
            if !matched_sockets.iter().any(|s| s.port == *port) {
                missing_expected_ports.push(*port);
            }
        }

        if !matched_sockets.is_empty() {
            for sock in &matched_sockets {
                let has_finding = doctor.findings.iter().any(|f| {
                    f.domain == Resource::NETWORK_SOCKET_INVENTORY.name() && f.entity_id == sock.id
                });
                let pid_label = sock
                    .pid
                    .map_or_else(|| "unprivileged".to_owned(), |p| p.to_string());
                steps.push(ExplainStep {
                    axis: "vertical".into(),
                    layer: "s2.sockets".into(),
                    status: if has_finding { "attention" } else { "ok" }.into(),
                    detail: format!(
                        "{:?} {}:{} listening (exposure: {:?}, process: {}, pid: {})",
                        sock.protocol,
                        if self.caller_ring == s2_spec::TrustRing::Lan {
                            "[redacted]"
                        } else {
                            &sock.local_addr
                        },
                        sock.port,
                        sock.exposure,
                        sock.process_name,
                        pid_label
                    ),
                });
                push_unique_cmd(
                    &mut inspect_cmds,
                    format!(
                        "s2 system.network.socket.inventory where port={}",
                        sock.port
                    ),
                );
            }
        }
        if !missing_expected_ports.is_empty() {
            let ports_csv = missing_expected_ports
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.sockets".into(),
                status: "missing".into(),
                detail: format!(
                    "No listening socket bound on expected port(s): {ports_csv} on host `{}`",
                    facts.hostname
                ),
            });
            push_unique_cmd(
                &mut inspect_cmds,
                format!(
                    "s2 system.network.socket.inventory where port={}",
                    missing_expected_ports[0]
                ),
            );
        }

        for svc in &matched_services {
            let status = if svc.crashed || svc.status != ServiceStatus::up {
                "attention"
            } else {
                "ok"
            };
            let meaning_suffix = if svc.exit_code != 0 && !svc.exit_code_meaning.trim().is_empty() {
                format!(" ({})", svc.exit_code_meaning)
            } else {
                String::new()
            };
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.services".into(),
                status: status.into(),
                detail: format!(
                    "Service `{}` ({}) status={:?}, startup={:?}, exit_code={}{}, dependents_running={}",
                    svc.id,
                    svc.display_name,
                    svc.status,
                    svc.start_mode,
                    svc.exit_code,
                    meaning_suffix,
                    svc.dependents_running
                ),
            });
            push_unique_cmd(
                &mut inspect_cmds,
                inspect_item(Resource::SERVICE_INVENTORY, &svc.id),
            );
        }

        for proc in &matched_processes {
            let status = if proc.memory_share >= 0.80 {
                "attention"
            } else {
                "ok"
            };
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.processes".into(),
                status: status.into(),
                detail: format!(
                    "Process `{}` (pid {}, working_set={} MiB, threads={})",
                    proc.name, proc.id, proc.working_set_mb, proc.threads
                ),
            });
            push_unique_cmd(
                &mut inspect_cmds,
                inspect_item(Resource::PROCESS_INVENTORY, &proc.id.to_string()),
            );
        }

        let matched_any_vertical = !matched_sockets.is_empty()
            || !matched_services.is_empty()
            || !matched_processes.is_empty();

        if !matched_any_vertical && missing_expected_ports.is_empty() {
            steps.push(ExplainStep {
                axis: "vertical".into(),
                layer: "s2.host".into(),
                status: "missing".into(),
                detail: format!(
                    "No local listening socket, service, or process matched `{trimmed}` on host `{}`.",
                    facts.hostname
                ),
            });
        }

        if self
            .check_policy(
                "system.condition.inventory",
                s2_spec::PolicyVerb::Read,
                self.caller_ring,
                self.caller_read_only,
            )
            .is_ok()
        {
            for condition in crate::conditions::observe(self.adapter.as_ref()) {
                if matches!(
                    condition.severity.as_str(),
                    "warning" | "critical" | "error"
                ) {
                    steps.push(ExplainStep {
                        axis: "vertical".into(),
                        layer: "s2.conditions".into(),
                        status: "attention".into(),
                        detail: format!(
                            "{} is {} ({})",
                            condition.id, condition.state, condition.evidence
                        ),
                    });
                    push_unique_cmd(&mut inspect_cmds, "s2 condition.inventory".into());
                }
            }
        }

        // Correlate doctor findings affecting matched entities or host storage/network bottlenecks
        let matched_socket_ids: BTreeSet<&str> =
            matched_sockets.iter().map(|s| s.id.as_str()).collect();
        let mut doctor_step_count = 0usize;
        for finding in &doctor.findings {
            let affects_entity = (finding.domain == Resource::SERVICE_INVENTORY.name()
                && matched_service_ids.contains(&finding.entity_id))
                || (finding.domain == Resource::NETWORK_SOCKET_INVENTORY.name()
                    && matched_socket_ids.contains(finding.entity_id.as_str()))
                || matches_any_term(&finding.entity_id, &match_terms)
                || matches_any_term(&finding.summary, &match_terms);
            let is_host_bottleneck = matches!(
                Resource::resolve(&finding.domain),
                Some(
                    Resource::STORAGE_VOLUME_INVENTORY
                        | Resource::DEVICE_INVENTORY
                        | Resource::COMPUTE_MEMORY_INVENTORY
                )
            );

            if affects_entity || is_host_bottleneck {
                steps.push(ExplainStep {
                    axis: "vertical".into(),
                    layer: format!("s2.doctor.{}", finding.domain),
                    status: "attention".into(),
                    detail: format!("[{}] {}", finding.code, finding.summary),
                });
                push_unique_cmd(&mut inspect_cmds, finding.inspect_cmd.clone());
                doctor_step_count += 1;
            }
        }
        push_unique_cmd(&mut inspect_cmds, "s2 doctor".into());

        // 3. Synthesize crisp verdict
        let down_service = matched_services
            .iter()
            .find(|s| s.crashed || s.status != ServiceStatus::up);
        let horizontal_attention = steps
            .iter()
            .any(|s| s.axis == "horizontal" && s.status == "attention");
        let vertical_attention_count = steps
            .iter()
            .filter(|s| s.axis == "vertical" && s.status == "attention")
            .count();

        if let Some(service) = down_service {
            let next = inspect_item(Resource::SERVICE_INVENTORY, &service.id);
            inspect_cmds.retain(|s| s != &next);
            inspect_cmds.insert(0, next);
        }
        let verdict = if !missing_expected_ports.is_empty() {
            let ports_csv = missing_expected_ports
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            if let Some(svc) = down_service {
                format!(
                    "Unreachable: no listener on {ports_csv}. Service `{}` {} (exit code {}). Check its logs before restarting it.",
                    svc.id,
                    if svc.crashed { "crashed" } else { "is stopped" },
                    svc.exit_code
                )
            } else {
                format!(
                    "Unreachable: `{trimmed}` expects local port(s) {ports_csv}, but no listening socket is bound on `{}`.",
                    facts.hostname
                )
            }
        } else if let Some(svc) = down_service {
            format!(
                "Attention: service `{}` is {:?} (exit_code={}) on host `{}`.",
                svc.id, svc.status, svc.exit_code, facts.hostname
            )
        } else if horizontal_attention {
            format!("Network checks failed for `{trimmed}`. Check the route and its upstream.")
        } else if !matched_any_vertical && matched_routes.is_empty() {
            format!(
                "Not found: no local service, process, listening socket, or published route matched `{trimmed}` on `{}`.",
                facts.hostname
            )
        } else if vertical_attention_count > 0 {
            format!(
                "Attention: `{trimmed}` is active on `{}`, with {vertical_attention_count} host finding(s){} requiring review.",
                facts.hostname,
                if doctor_step_count > 0 {
                    format!(" ({doctor_step_count} doctor anomaly/bottleneck)")
                } else {
                    String::new()
                }
            )
        } else if koi_connected && !matched_routes.is_empty() {
            format!(
                "Healthy: `{trimmed}` traced cleanly across mesh routing ({}) and host telemetry on `{}`.",
                matched_routes[0].url, facts.hostname
            )
        } else if koi_connected {
            format!(
                "Healthy (local): `{trimmed}` is active on `{}` (no published route mapped).",
                facts.hostname
            )
        } else {
            format!(
                "Healthy (host-only): `{trimmed}` is active on `{}`.",
                facts.hostname
            )
        };

        Ok(S2Response::Explain(ExplainReport {
            target: trimmed.to_owned(),
            koi_connected,
            verdict,
            steps,
            inspect_cmds,
        }))
    }

    pub(super) fn enrich_receipt_horizontal_routes(
        &self,
        service_id: &str,
        receipt: &mut MutationReceipt,
    ) {
        let koi = self.koi_space_summary();
        if !koi.connected || koi.local_routes.is_empty() {
            return;
        }

        let svc_record = self
            .adapter
            .services(Some(service_id))
            .ok()
            .and_then(|mut v| v.drain(..).next());

        let is_runtime = is_horizontal_runtime_service(
            service_id,
            svc_record.as_ref().map(|s| s.display_name.as_str()),
            svc_record.as_ref().map(|s| s.binary_path.as_str()),
        );

        let mut owned_ports: BTreeSet<u64> = BTreeSet::new();
        if let Some(pid) = svc_record.as_ref().and_then(|s| s.pid)
            && let Ok(sockets) = self.adapter.sockets()
        {
            for sock in sockets {
                if sock.state == SocketState::listen && sock.pid == Some(pid) {
                    owned_ports.insert(sock.port);
                }
            }
        }

        let mut routes: Vec<String> = Vec::new();
        for route in &koi.local_routes {
            let port_match = extract_port_from_upstream(&route.upstream)
                .is_some_and(|p| owned_ports.contains(&p));
            if is_runtime || port_match {
                let lhs = if !route.url.trim().is_empty() {
                    route.url.trim()
                } else if !route.fqdn.trim().is_empty() {
                    route.fqdn.trim()
                } else {
                    route.prefix.trim()
                };
                let entry = if route.upstream.trim().is_empty() {
                    lhs.to_owned()
                } else {
                    format!("{lhs} -> {}", route.upstream.trim())
                };
                if !routes.contains(&entry) {
                    routes.push(entry);
                }
            }
        }
        receipt.horizontal_routes = routes;
    }

    pub(super) fn execute_snapshot(&self, path: Option<String>) -> Result<S2Response, S2Error> {
        let snapshot = capture_host_snapshot(self.adapter.as_ref())?;
        if let Some(ref p) = path {
            let file_path = Path::new(p);
            if let Some(parent) = file_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|e| {
                    S2Error::Adapter(format!(
                        "failed to create snapshot directory `{}`: {e}",
                        parent.display()
                    ))
                })?;
            }
            let json = serde_json::to_string_pretty(&snapshot)
                .map_err(|e| S2Error::Adapter(format!("failed to serialize host snapshot: {e}")))?;
            fs::write(file_path, json)
                .map_err(|e| S2Error::Adapter(format!("failed to write snapshot to `{p}`: {e}")))?;
        }
        Ok(S2Response::Snapshot {
            snapshot,
            saved_to: path,
        })
    }

    pub(super) fn execute_diff(&self, path: &str) -> Result<S2Response, S2Error> {
        let raw = fs::read_to_string(path).map_err(|e| {
            S2Error::Adapter(format!("failed to read baseline snapshot `{path}`: {e}"))
        })?;
        let baseline: HostSnapshot = serde_json::from_str(&raw).map_err(|e| {
            S2Error::Adapter(format!(
                "Invalid or legacy snapshot. Capture a new baseline for `{path}`: {e}"
            ))
        })?;
        let current = capture_host_snapshot(self.adapter.as_ref())?;
        Ok(S2Response::Diff(HostDiff::between(&baseline, &current)?))
    }
}

fn parse_target_port(target: &str) -> Option<u64> {
    let candidate = target
        .trim()
        .strip_prefix("port:")
        .or_else(|| target.trim().strip_prefix(':'))
        .unwrap_or(target.trim());
    candidate
        .parse::<u64>()
        .ok()
        .filter(|p| *p > 0 && *p <= 65_535)
}

fn extract_prefix_candidate(target: &str) -> Option<String> {
    let trimmed = target.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("").trim();
    if let Some((first_label, _)) = host.split_once('.')
        && !first_label.is_empty()
        && first_label.chars().any(|c| c.is_ascii_alphabetic())
    {
        return Some(first_label.to_ascii_lowercase());
    }
    None
}

fn extract_port_from_upstream(upstream: &str) -> Option<u64> {
    let mut s = upstream.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((_, rest)) = s.split_once("://") {
        s = rest;
    }
    if let Some((authority, _)) = s.split_once(['/', '?', '#']) {
        s = authority;
    }
    if let Some((_, host_port)) = s.rsplit_once('@') {
        s = host_port;
    }
    if let Some(after_bracket) = s.strip_prefix('[') {
        let (_, port_part) = after_bracket.split_once("]:")?;
        return port_part.trim().parse::<u64>().ok();
    }
    let (_, port_part) = s.rsplit_once(':')?;
    port_part.trim().parse::<u64>().ok()
}

// Never turn an arbitrary remote endpoint's port into a missing local listener.
fn local_port(endpoint: &str) -> Option<u64> {
    let raw = endpoint.trim();
    let authority = raw
        .split_once("://")
        .map_or(raw, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()?;
    let (host, port) = authority.rsplit_once(':')?;
    let ip = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
    if host.eq_ignore_ascii_case("localhost")
        || ip.is_ok_and(|addr| addr.is_loopback() || addr.is_unspecified())
    {
        parse_target_port(port)
    } else {
        None
    }
}

fn collect_upstreams(value: &Value, ports: &mut BTreeSet<u64>, terms: &mut Vec<String>) {
    if let Some(items) = value.as_array() {
        for item in items {
            collect_upstreams(item, ports, terms);
        }
        return;
    }
    let endpoint = value.as_str().or_else(|| value.get("upstream")?.as_str());
    let host = ["host", "address", "addr"]
        .iter()
        .find_map(|k| value.get(k)?.as_str());
    let port = value
        .get("port")
        .or_else(|| value.get("upstream_port"))
        .and_then(|v| parse_target_port(&v.to_string()));
    let local = match (endpoint, host, port) {
        (Some(addr), _, _) => local_port(addr),
        (_, Some(addr), Some(p)) => local_port(&format!("{addr}:{p}")),
        (_, Some(addr), _) => local_port(addr),
        _ => port,
    };
    if let Some(port) = local {
        ports.insert(port);
    }
    if local.is_some() || (endpoint.is_none() && host.is_none()) {
        for key in ["service", "service_name", "unit", "upstream_service"] {
            if let Some(name) = value.get(key).and_then(Value::as_str) {
                push_unique_term(terms, &name.to_ascii_lowercase());
            }
        }
    }
    for key in [
        "steps",
        "routes",
        "route",
        "upstreams",
        "upstream",
        "details",
        "data",
    ] {
        if let Some(child) = value.get(key) {
            collect_upstreams(child, ports, terms);
        }
    }
}

fn normalize_explain_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ok" | "healthy" | "pass" | "passed" | "reachable" | "up" => "ok",
        "attention" | "warn" | "warning" | "degraded" | "error" | "fail" | "failed"
        | "unreachable" | "down" => "attention",
        "missing" | "not_found" | "absent" | "none" => "missing",
        _ => "unknown",
    }
}

fn infer_status_from_text(text: &str) -> &'static str {
    let low = text.to_ascii_lowercase();
    if low.contains("unreachable")
        || low.contains("fail")
        || low.contains("error")
        || low.contains("attention")
        || low.contains("refused")
        || low.contains("degraded")
    {
        "attention"
    } else if low.contains("not found") || low.contains("missing") {
        "missing"
    } else if low.contains("healthy") || low.contains("reachable") || low.contains("ok") {
        "ok"
    } else {
        "unknown"
    }
}

fn push_unique_term(terms: &mut Vec<String>, term: &str) {
    let t = term.trim();
    if !t.is_empty() && !terms.iter().any(|existing| existing == t) {
        terms.push(t.to_owned());
    }
}

fn push_unique_cmd(cmds: &mut Vec<String>, cmd: String) {
    if !cmd.trim().is_empty() && !cmds.contains(&cmd) {
        cmds.push(cmd);
    }
}

fn matches_any_term(haystack: &str, terms: &[String]) -> bool {
    if haystack.trim().is_empty() {
        return false;
    }
    let h = haystack.to_ascii_lowercase();
    let h_stem = h.strip_suffix(".exe").unwrap_or(&h);
    terms.iter().any(|term| {
        let t_stem = term.strip_suffix(".exe").unwrap_or(term.as_str());
        !t_stem.is_empty() && (h.contains(t_stem) || h_stem == t_stem)
    })
}

fn is_horizontal_runtime_service(
    service_id: &str,
    display_name: Option<&str>,
    binary_path: Option<&str>,
) -> bool {
    let id_low = service_id.to_ascii_lowercase();
    let matches_token = |hay: &str| {
        hay.contains("docker")
            || hay.contains("podman")
            || hay.contains("containerd")
            || hay.contains("w3svc")
            || hay.contains("nginx")
            || hay.contains("caddy")
    };
    let matches_short_name = |name: &str| {
        matches!(name, "koi" | "koid" | "s2" | "s2d")
            || name.starts_with("koi-")
            || name.starts_with("koi_")
            || name.starts_with("s2-")
            || name.starts_with("s2_")
    };
    if matches_token(&id_low) || matches_short_name(&id_low) {
        return true;
    }
    if let Some(disp) = display_name {
        let d_low = disp.to_ascii_lowercase();
        if matches_token(&d_low) {
            return true;
        }
    }
    if let Some(bin) = binary_path {
        let b_low = bin.to_ascii_lowercase();
        if matches_token(&b_low) {
            return true;
        }
    }
    false
}
