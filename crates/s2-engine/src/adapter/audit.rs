use super::*;
use s2_spec::ResourcePath as Resource;

/// An OS label is not necessarily a safe command argument. If it cannot be
/// addressed as a single selector, offer the collection instead.
pub(crate) fn inspect_item(resource: Resource, id: &str) -> String {
    let name = resource.name();
    let root = name.strip_suffix(".inventory").unwrap_or(name);
    if !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
    {
        format!("s2 {}[{id}]", root.trim_start_matches("system."))
    } else {
        format!("s2 {name}")
    }
}

fn map_rule_severity(
    severity: linqr::policy::RuleSeverity,
    elevated_warn: bool,
) -> AnomalySeverity {
    match severity {
        linqr::policy::RuleSeverity::Must => AnomalySeverity::warning,
        linqr::policy::RuleSeverity::Warn if elevated_warn => AnomalySeverity::warning,
        linqr::policy::RuleSeverity::Warn => AnomalySeverity::advisory,
    }
}

/// Outcome of observing and auditing one required host domain.
#[derive(Clone, Debug, PartialEq)]
pub struct DomainAuditResult {
    pub observation: SourceObservation,
    pub findings: Vec<AnomalyFinding>,
}

impl DomainAuditResult {
    pub fn available(
        domain: impl Into<String>,
        source: impl Into<String>,
        checks_evaluated: usize,
        observed_at_ms: u64,
        revision: Option<u64>,
        findings: Vec<AnomalyFinding>,
    ) -> Self {
        Self {
            observation: SourceObservation::available(
                domain,
                source,
                checks_evaluated,
                observed_at_ms,
                revision,
            ),
            findings,
        }
    }

    pub fn stale(
        domain: impl Into<String>,
        source: impl Into<String>,
        checks_evaluated: usize,
        observed_at_ms: u64,
        revision: Option<u64>,
        reason: impl Into<String>,
        findings: Vec<AnomalyFinding>,
    ) -> Self {
        Self {
            observation: SourceObservation::stale(
                domain,
                source,
                checks_evaluated,
                observed_at_ms,
                revision,
                reason,
            ),
            findings,
        }
    }

    pub fn unavailable(
        domain: impl Into<String>,
        source: impl Into<String>,
        observed_at_ms: u64,
        revision: Option<u64>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            observation: SourceObservation::unavailable(
                domain,
                source,
                observed_at_ms,
                revision,
                reason,
            ),
            findings: Vec::new(),
        }
    }
}

/// Complete single-pass host observation bundle shared by `doctor`, `this`, `card`, and `snapshot`.
#[derive(Clone, Debug)]
pub struct HostAuditBundle {
    pub info: AdapterInfo,
    pub facts: HostFacts,
    pub memory: Vec<MemoryPool>,
    pub storage: Vec<StorageVolume>,
    pub devices: Vec<DeviceRecord>,
    pub sockets: Vec<SocketBinding>,
    pub services: Vec<ServiceRecord>,
    pub doctor: DoctorReport,
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// Pure aggregation rule shared by `doctor`, `this`, and `card`.
///
/// - Counts `total_checks_evaluated` **only** across completed (`state != unavailable`) domains.
/// - Preserves usable `findings` from every completed or stale domain even when others fail.
/// - Applies [`CardHealth::from_audit`]: a required source that failed, expired, or was never
///   observed can never yield [`CardHealth::Ok`].
pub fn aggregate_doctor_report(hostname: &str, results: Vec<DomainAuditResult>) -> DoctorReport {
    let mut findings = Vec::new();
    let mut observations = Vec::with_capacity(results.len());
    let mut total_checks = 0usize;

    for res in results {
        if res.observation.state != CoverageState::Unavailable {
            total_checks = total_checks.saturating_add(res.observation.checks_evaluated);
            findings.extend(res.findings);
        }
        observations.push(res.observation);
    }

    let coverage = ObservationCoverage::from_sources(observations);
    let health = CardHealth::from_audit(findings.len(), &coverage);
    let anomaly_count = findings.len();

    DoctorReport {
        hostname: hostname.to_owned(),
        health,
        coverage,
        total_checks_evaluated: total_checks,
        anomaly_count,
        findings,
    }
}

fn audit_memory_domain(
    memory: &[MemoryPool],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match memory.audit(&MemoryPool::policy()) {
        Ok(mem_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in mem_violations {
                for v in violations {
                    let severity = if row.usage_ratio >= 0.95 {
                        AnomalySeverity::critical
                    } else {
                        map_rule_severity(v.severity, false)
                    };
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity,
                        domain: Resource::COMPUTE_MEMORY_INVENTORY.name().into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Memory pool `{}` ({:?}) is at {:.1}% capacity ({} MiB free of {} MiB)",
                            row.name,
                            row.medium,
                            row.usage_ratio * 100.0,
                            row.available_mb,
                            row.total_mb
                        ),
                        inspect_cmd: inspect_item(Resource::COMPUTE_MEMORY_INVENTORY, &row.id),
                    });
                }
            }
            DomainAuditResult::available(
                Resource::COMPUTE_MEMORY_INVENTORY.name(),
                source,
                memory.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            Resource::COMPUTE_MEMORY_INVENTORY.name(),
            source,
            observed_at_ms,
            revision,
            format!("memory policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_storage_domain(
    storage: &[StorageVolume],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match storage.audit(&StorageVolume::policy()) {
        Ok(st_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in st_violations {
                for v in violations {
                    let severity = if row.usage_ratio >= 0.95 {
                        AnomalySeverity::critical
                    } else {
                        map_rule_severity(v.severity, false)
                    };
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity,
                        domain: Resource::STORAGE_VOLUME_INVENTORY.name().into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Volume `{}` ({}) is {:.1}% full ({} MiB free)",
                            row.mount,
                            row.filesystem,
                            row.usage_ratio * 100.0,
                            row.available_mb
                        ),
                        inspect_cmd: inspect_item(Resource::STORAGE_VOLUME_INVENTORY, &row.id),
                    });
                }
            }
            DomainAuditResult::available(
                Resource::STORAGE_VOLUME_INVENTORY.name(),
                source,
                storage.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            Resource::STORAGE_VOLUME_INVENTORY.name(),
            source,
            observed_at_ms,
            revision,
            format!("storage policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_devices_domain(
    devices: &[DeviceRecord],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match devices.audit(&DeviceRecord::policy()) {
        Ok(dev_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in dev_violations {
                for v in violations {
                    if v.code == "DEVICE_DRIVER_HEALTHY" {
                        findings.push(AnomalyFinding {
                            code: v.code,
                            severity: map_rule_severity(v.severity, false),
                            domain: Resource::DEVICE_INVENTORY.name().into(),
                            entity_id: row.id.clone(),
                            summary: format!(
                                "Device `{}` has degraded driver binding (Win32 problem_code={}: {})",
                                row.name, row.problem_code, row.problem_reason
                            ),
                            inspect_cmd: inspect_item(Resource::DEVICE_INVENTORY, &row.id),
                        });
                    } else if v.code == "DEVICE_LINK_FULL_SPEED" {
                        let detail_suffix = row
                            .link_detail
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .map(|d| format!(" [{d}]"))
                            .unwrap_or_default();
                        findings.push(AnomalyFinding {
                            code: v.code,
                            severity: map_rule_severity(v.severity, true),
                            domain: Resource::DEVICE_INVENTORY.name().into(),
                            entity_id: row.id.clone(),
                            summary: format!(
                                "Device `{}` on {:?} negotiated {} Mbps below rated {} Mbps{}",
                                row.name,
                                row.port.connector,
                                row.bus.speed_mbps.unwrap_or(0),
                                row.bus.max_mbps.unwrap_or(0),
                                detail_suffix
                            ),
                            inspect_cmd: "s2 device.inventory where bus.bottlenecked".into(),
                        });
                    }
                }
            }
            DomainAuditResult::available(
                Resource::DEVICE_INVENTORY.name(),
                source,
                devices.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            Resource::DEVICE_INVENTORY.name(),
            source,
            observed_at_ms,
            revision,
            format!("devices policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_sockets_domain(
    sockets: &[SocketBinding],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match sockets.audit(&SocketBinding::policy()) {
        Ok(sock_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in sock_violations {
                for v in violations {
                    let pid_label = row
                        .pid
                        .map_or_else(|| "unprivileged".to_owned(), |p| p.to_string());
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity: map_rule_severity(v.severity, true),
                        domain: Resource::NETWORK_SOCKET_INVENTORY.name().into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Sensitive port {}/{:?} ({}, pid {}) is exposed on {:?} ({})",
                            row.port,
                            row.protocol,
                            row.process_name,
                            pid_label,
                            row.exposure,
                            row.local_addr
                        ),
                        inspect_cmd: format!("s2 network.socket.inventory where port={}", row.port),
                    });
                }
            }
            DomainAuditResult::available(
                Resource::NETWORK_SOCKET_INVENTORY.name(),
                source,
                sockets.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            Resource::NETWORK_SOCKET_INVENTORY.name(),
            source,
            observed_at_ms,
            revision,
            format!("sockets policy rule evaluation failed: {err}"),
        ),
    }
}

fn audit_services_domain(
    services: &[ServiceRecord],
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
) -> DomainAuditResult {
    use linqr::prelude::*;
    match services.audit(&ServiceRecord::policy()) {
        Ok(svc_violations) => {
            let mut findings = Vec::new();
            for (row, violations) in svc_violations {
                for v in violations {
                    let meaning_suffix = if row.exit_code_meaning.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", row.exit_code_meaning)
                    };
                    findings.push(AnomalyFinding {
                        code: v.code,
                        severity: map_rule_severity(v.severity, false),
                        domain: Resource::SERVICE_INVENTORY.name().into(),
                        entity_id: row.id.clone(),
                        summary: format!(
                            "Autostart service `{}` ({}) is down with non-zero exit_code={}{}",
                            row.id, row.display_name, row.exit_code, meaning_suffix
                        ),
                        inspect_cmd: inspect_item(Resource::SERVICE_INVENTORY, &row.id),
                    });
                }
            }
            DomainAuditResult::available(
                Resource::SERVICE_INVENTORY.name(),
                source,
                services.len(),
                observed_at_ms,
                revision,
                findings,
            )
        }
        Err(err) => DomainAuditResult::unavailable(
            Resource::SERVICE_INVENTORY.name(),
            source,
            observed_at_ms,
            revision,
            format!("services policy rule evaluation failed: {err}"),
        ),
    }
}

/// Compute `DoctorReport` using compiled `LinqR` `#[rules]` policies with explicit source
/// provenance and observation timestamp.
// Borrow each inventory directly alongside the provenance of this observation.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_doctor_with_provenance(
    hostname: &str,
    source: &str,
    observed_at_ms: u64,
    revision: Option<u64>,
    memory: &[MemoryPool],
    storage: &[StorageVolume],
    devices: &[DeviceRecord],
    sockets: &[SocketBinding],
    services: &[ServiceRecord],
) -> DoctorReport {
    let results = vec![
        audit_memory_domain(memory, source, observed_at_ms, revision),
        audit_storage_domain(storage, source, observed_at_ms, revision),
        audit_devices_domain(devices, source, observed_at_ms, revision),
        audit_sockets_domain(sockets, source, observed_at_ms, revision),
        audit_services_domain(services, source, observed_at_ms, revision),
    ];
    aggregate_doctor_report(hostname, results)
}

/// Compute `DoctorReport` using compiled `LinqR` `#[rules]` policies across all host domains.
pub fn evaluate_doctor(
    hostname: &str,
    memory: &[MemoryPool],
    storage: &[StorageVolume],
    devices: &[DeviceRecord],
    sockets: &[SocketBinding],
    services: &[ServiceRecord],
) -> DoctorReport {
    evaluate_doctor_with_provenance(
        hostname,
        "linqr/rules",
        now_epoch_ms(),
        None,
        memory,
        storage,
        devices,
        sockets,
        services,
    )
}

/// Collects all five required host domains independently, preserving usable findings and reporting
/// any acquisition or rule-evaluation failure as an explicit coverage gap rather than fabricating
/// empty healthy results.
pub fn collect_host_audit<T: telemetry::AuditSource + ?Sized>(
    adapter: &T,
) -> Result<HostAuditBundle, S2Error> {
    let info = adapter.info();
    let facts = adapter.host_facts()?;
    let source = info.adapter_id.as_str();

    let mut results = Vec::with_capacity(5);

    let mem_ts = now_epoch_ms();
    let memory = match adapter.memory_pools() {
        Ok(rows) => {
            results.push(audit_memory_domain(&rows, source, mem_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                Resource::COMPUTE_MEMORY_INVENTORY.name(),
                source,
                mem_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let stor_ts = now_epoch_ms();
    let storage = match adapter.storage_volumes() {
        Ok(rows) => {
            results.push(audit_storage_domain(&rows, source, stor_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                Resource::STORAGE_VOLUME_INVENTORY.name(),
                source,
                stor_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let dev_ts = now_epoch_ms();
    let devices = match adapter.devices() {
        Ok((rows, _)) => {
            results.push(audit_devices_domain(&rows, source, dev_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                Resource::DEVICE_INVENTORY.name(),
                source,
                dev_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let sock_ts = now_epoch_ms();
    let sockets = match adapter.sockets() {
        Ok(rows) => {
            results.push(audit_sockets_domain(&rows, source, sock_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                Resource::NETWORK_SOCKET_INVENTORY.name(),
                source,
                sock_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let svc_ts = now_epoch_ms();
    let services = match adapter.services() {
        Ok(rows) => {
            results.push(audit_services_domain(&rows, source, svc_ts, None));
            rows
        }
        Err(err) => {
            results.push(DomainAuditResult::unavailable(
                Resource::SERVICE_INVENTORY.name(),
                source,
                svc_ts,
                None,
                err.to_string(),
            ));
            Vec::new()
        }
    };

    let doctor = aggregate_doctor_report(&facts.hostname, results);

    Ok(HostAuditBundle {
        info,
        facts,
        memory,
        storage,
        devices,
        sockets,
        services,
        doctor,
    })
}
