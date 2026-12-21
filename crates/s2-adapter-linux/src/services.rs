use crate::identity::InitSystem;
use crate::sockets::read_sockets;
use s2_engine::S2Error;
use s2_spec::{
    ExposureScope, MutationReceipt, RawServiceAtom, ReceiptOutcome, ServiceDependency,
    ServiceExposure, ServiceKind, ServiceRecord, ServiceRecoveryAction, ServiceStartMode,
    ServiceStatus, ServiceVerb, SocketState,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

// ============================================================================
// SYSTEMD PURE PARSERS
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemdUnitRow {
    pub id: String,
    pub load: String,
    pub active: String,
    pub sub: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemdShowProps {
    pub id: String,
    pub description: String,
    pub active_state: String,
    pub sub_state: String,
    pub main_pid: u64,
    pub unit_file_state: String,
    pub exec_main_status: u32,
    pub wants: Vec<String>,
    pub requires: Vec<String>,
    pub triggered_by: Vec<String>,
    pub restart: String,
    pub exec_start: String,
    pub user: String,
    pub memory_current: Option<u64>,
    pub unit_type: String,
}

fn strip_service_suffix(unit: &str) -> String {
    unit.strip_suffix(".service").unwrap_or(unit).to_owned()
}

fn ensure_service_suffix(id: &str) -> String {
    if id.ends_with(".service") {
        id.to_owned()
    } else {
        format!("{id}.service")
    }
}

/// Parses `systemctl list-units --type=service --all --no-pager --no-legend`.
pub fn parse_systemd_list_units(output: &str) -> Vec<SystemdUnitRow> {
    let mut rows = Vec::new();
    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Strip leading failed-unit bullet marker (`●`, `*`, `×`) if present.
        let line = trimmed
            .trim_start_matches(['●', '*', '×'])
            .trim_start();
        let mut parts = line.split_whitespace();
        let (Some(unit), Some(load), Some(active), Some(sub)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if !unit.ends_with(".service") {
            continue;
        }
        let description = parts.collect::<Vec<_>>().join(" ");
        rows.push(SystemdUnitRow {
            id: strip_service_suffix(unit),
            load: load.to_owned(),
            active: active.to_owned(),
            sub: sub.to_owned(),
            description,
        });
    }
    rows
}

fn parse_unit_list_prop(val: &str) -> Vec<String> {
    val.split_whitespace()
        .filter(|u| u.ends_with(".service"))
        .map(strip_service_suffix)
        .collect()
}

fn extract_exec_start_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Format from `systemctl show`: `{ path=/usr/sbin/sshd ; argv[]=/usr/sbin/sshd -D ... }`
    if let Some(idx) = trimmed.find("path=") {
        let rest = &trimmed[idx + 5..];
        let end = rest
            .find([';', '}', ' '])
            .unwrap_or(rest.len());
        return rest[..end].trim().to_owned();
    }
    trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_owned()
}

/// Parses one or more `systemctl show` property blocks (separated by blank lines).
pub fn parse_systemd_show(output: &str) -> Vec<SystemdShowProps> {
    let mut results = Vec::new();
    let mut current = SystemdShowProps::default();
    let mut has_data = false;

    let flush = |cur: &mut SystemdShowProps,
                 has_data: &mut bool,
                 results: &mut Vec<SystemdShowProps>| {
        if *has_data && !cur.id.is_empty() {
            results.push(std::mem::take(cur));
        } else {
            *cur = SystemdShowProps::default();
        }
        *has_data = false;
    };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush(&mut current, &mut has_data, &mut results);
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        has_data = true;
        match key {
            "Id" => current.id = strip_service_suffix(val.trim()),
            "Description" => current.description = val.trim().to_owned(),
            "ActiveState" => current.active_state = val.trim().to_owned(),
            "SubState" => current.sub_state = val.trim().to_owned(),
            "MainPID" => {
                if let Ok(pid) = val.trim().parse::<u64>() {
                    current.main_pid = pid;
                }
            }
            "UnitFileState" => current.unit_file_state = val.trim().to_owned(),
            "ExecMainStatus" => {
                if let Ok(code) = val.trim().parse::<u32>() {
                    current.exec_main_status = code;
                }
            }
            "Wants" => current.wants = parse_unit_list_prop(val),
            "Requires" => current.requires = parse_unit_list_prop(val),
            "TriggeredBy" => {
                current.triggered_by = val
                    .split_whitespace()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            "Restart" => current.restart = val.trim().to_owned(),
            "ExecStart" => current.exec_start = extract_exec_start_path(val),
            "User" => current.user = val.trim().to_owned(),
            "MemoryCurrent" => {
                if let Ok(bytes) = val.trim().parse::<u64>()
                    && bytes < u64::MAX
                {
                    current.memory_current = Some(bytes);
                }
            }
            "Type" => current.unit_type = val.trim().to_owned(),
            _ => {}
        }
    }
    flush(&mut current, &mut has_data, &mut results);
    results
}

fn linux_exit_code_meaning(code: u32) -> String {
    match code {
        0 => String::new(),
        1 => "Generic error (exit status 1)".to_owned(),
        2 => "Invalid argument or misuse (exit status 2)".to_owned(),
        126 => "Command invoked cannot execute (exit status 126)".to_owned(),
        127 => "Command not found (exit status 127)".to_owned(),
        134 => "SIGABRT: Process aborted (exit status 134)".to_owned(),
        137 => "SIGKILL: Process killed / possible OOM (exit status 137)".to_owned(),
        139 => "SIGSEGV: Segmentation fault (exit status 139)".to_owned(),
        143 => "SIGTERM: Terminated (exit status 143)".to_owned(),
        other => format!("Linux exit status {other}"),
    }
}

fn map_systemd_status(active: &str, sub: &str) -> ServiceStatus {
    match active {
        "active" | "reloading" => ServiceStatus::up,
        "activating" => ServiceStatus::starting,
        "deactivating" => ServiceStatus::stopping,
        _ => match sub {
            "running" | "exited" => ServiceStatus::up,
            "start" | "start-pre" | "start-post" => ServiceStatus::starting,
            "stop" | "stop-sigterm" | "stop-sigkill" => ServiceStatus::stopping,
            _ => ServiceStatus::down,
        },
    }
}

fn map_systemd_start_mode(unit_file_state: &str) -> ServiceStartMode {
    match unit_file_state {
        "enabled" | "enabled-runtime" | "static" => ServiceStartMode::auto,
        "disabled" | "masked" | "masked-runtime" => ServiceStartMode::disabled,
        _ => ServiceStartMode::manual,
    }
}

fn map_systemd_recovery(restart: &str) -> ServiceRecoveryAction {
    match restart {
        "always" | "on-failure" | "on-abnormal" | "on-abort" | "on-watchdog" | "on-success" => {
            ServiceRecoveryAction::restart
        }
        "" | "no" => ServiceRecoveryAction::none,
        _ => ServiceRecoveryAction::unknown,
    }
}

/// Converts parsed `systemctl show` blocks into S² `ServiceRecord`s and `ServiceDependency` edges.
pub fn systemd_props_to_records(
    props_list: &[SystemdShowProps],
    caller_elevated: bool,
    pid_sockets: &HashMap<u64, (u32, ServiceExposure)>,
) -> (Vec<ServiceRecord>, Vec<ServiceDependency>) {
    let mut deps = Vec::new();
    let mut dep_seq = 0usize;
    let mut depends_on_counts: HashMap<String, u32> = HashMap::new();
    let mut running_set: HashSet<String> = HashSet::new();

    for p in props_list {
        let status = map_systemd_status(&p.active_state, &p.sub_state);
        if status == ServiceStatus::up {
            running_set.insert(p.id.clone());
        }
    }

    let mut dependents_running: HashMap<String, u32> = HashMap::new();
    for p in props_list {
        let mut targets: Vec<String> = Vec::new();
        for dep in p.requires.iter().chain(p.wants.iter()) {
            if dep != &p.id && !targets.contains(dep) {
                targets.push(dep.clone());
            }
        }
        depends_on_counts.insert(p.id.clone(), targets.len() as u32);
        let svc_running = running_set.contains(&p.id);
        for target in targets {
            if svc_running {
                *dependents_running.entry(target.clone()).or_insert(0) += 1;
            }
            deps.push(ServiceDependency {
                id: format!("dep-{dep_seq}"),
                service_id: p.id.clone(),
                target_id: target,
            });
            dep_seq += 1;
        }
    }

    let mut records = Vec::with_capacity(props_list.len());
    for p in props_list {
        let status = map_systemd_status(&p.active_state, &p.sub_state);
        let start_mode = map_systemd_start_mode(&p.unit_file_state);
        let pid = if p.main_pid > 0 {
            Some(p.main_pid)
        } else {
            None
        };

        let (exit_code, exit_code_meaning) = if p.exec_main_status != 0 {
            (
                p.exec_main_status,
                linux_exit_code_meaning(p.exec_main_status),
            )
        } else if p.active_state == "failed" {
            (1, "systemd unit entered failed state".to_owned())
        } else {
            (0, String::new())
        };

        let (listening_ports, exposure) = pid
            .and_then(|pid_val| pid_sockets.get(&pid_val).copied())
            .unwrap_or((0, ServiceExposure::none));

        let display_name = if p.description.is_empty() {
            p.id.clone()
        } else {
            p.description.clone()
        };

        records.push(ServiceRecord::from_atom(RawServiceAtom {
            id: p.id.clone(),
            display_name,
            description: p.description.clone(),
            status,
            start_mode,
            service_kind: ServiceKind::own_process,
            pid,
            can_stop: status == ServiceStatus::up,
            exit_code,
            exit_code_meaning,
            trigger_started: !p.triggered_by.is_empty(),
            recovery_action: map_systemd_recovery(&p.restart),
            depends_on_count: depends_on_counts.get(&p.id).copied().unwrap_or(0),
            dependents_running: dependents_running.get(&p.id).copied().unwrap_or(0),
            working_set_mb: p.memory_current.map_or(0, |b| b / (1024 * 1024)),
            listening_ports,
            exposure,
            binary_path: p.exec_start.clone(),
            account: if p.user.is_empty() {
                "root".to_owned()
            } else {
                p.user.clone()
            },
            caller_elevated,
        }));
    }

    records.sort_by(|a, b| a.id.cmp(&b.id));
    (records, deps)
}

// ============================================================================
// OPENRC PURE PARSERS (ALPINE LINUX)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenRcStatusRow {
    pub name: String,
    pub status: ServiceStatus,
    pub crashed: bool,
    pub runlevel: String,
}

/// Parses `rc-status -a` output from OpenRC (Alpine Linux, Gentoo).
pub fn parse_openrc_status(output: &str) -> Vec<OpenRcStatusRow> {
    let mut rows = Vec::new();
    let mut current_runlevel = String::new();

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rl) = line.strip_prefix("Runlevel:") {
            current_runlevel = rl.trim().to_owned();
            continue;
        }
        if let Some(rl) = line.strip_prefix("Dynamic Runlevel:") {
            current_runlevel = rl.trim().to_owned();
            continue;
        }
        // Typical lines:
        //   `sshd                                    [  started  ]`
        //   `koi                         [  started 00:04:27 (0) ]` (OpenRC supervise-daemon)
        let Some(bracket_start) = line.rfind('[') else {
            continue;
        };
        let Some(bracket_end) = line.rfind(']') else {
            continue;
        };
        if bracket_end <= bracket_start {
            continue;
        }
        let name = line[..bracket_start].trim();
        if name.is_empty() {
            continue;
        }
        let state_word = line[bracket_start + 1..bracket_end]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let (status, crashed) = match state_word.as_str() {
            "started" => (ServiceStatus::up, false),
            "starting" => (ServiceStatus::starting, false),
            "stopping" => (ServiceStatus::stopping, false),
            "crashed" | "failed" => (ServiceStatus::down, true),
            "stopped" | "inactive" => (ServiceStatus::down, false),
            _ => (ServiceStatus::down, false),
        };
        rows.push(OpenRcStatusRow {
            name: name.to_owned(),
            status,
            crashed,
            runlevel: current_runlevel.clone(),
        });
    }

    rows
}

/// Parses `depend() { need ...; use ...; }` directives from an `/etc/init.d/<svc>` OpenRC script.
pub fn parse_openrc_init_script_deps(script_content: &str) -> Vec<String> {
    let mut deps = Vec::new();
    let mut in_depend = false;

    for raw_line in script_content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if !in_depend {
            if line.starts_with("depend()") || line.starts_with("depend ()") {
                in_depend = true;
            }
            continue;
        }
        if line.starts_with('}') {
            break;
        }
        let cleaned = line.trim_end_matches(';').trim();
        if let Some(rest) = cleaned
            .strip_prefix("need ")
            .or_else(|| cleaned.strip_prefix("use "))
        {
            for tok in rest.split_whitespace() {
                let dep = tok.trim_end_matches(';');
                if !dep.is_empty() && !deps.iter().any(|d| d == dep) {
                    deps.push(dep.to_owned());
                }
            }
        }
    }

    deps
}

/// Builds OpenRC `ServiceRecord`s and `ServiceDependency` edges from parsed status + init.d/runlevels.
pub fn openrc_rows_to_records(
    status_rows: &[OpenRcStatusRow],
    autostart_services: &HashSet<String>,
    init_d_scripts: &[String],
    deps_map: &HashMap<String, Vec<String>>,
    caller_elevated: bool,
) -> (Vec<ServiceRecord>, Vec<ServiceDependency>) {
    let mut merged: BTreeMap<String, OpenRcStatusRow> = BTreeMap::new();
    for row in status_rows {
        merged.insert(row.name.clone(), row.clone());
    }
    for script in init_d_scripts {
        merged.entry(script.clone()).or_insert_with(|| OpenRcStatusRow {
            name: script.clone(),
            status: ServiceStatus::down,
            crashed: false,
            runlevel: String::new(),
        });
    }

    let mut deps = Vec::new();
    let mut dep_seq = 0usize;
    let mut dependents_running: HashMap<String, u32> = HashMap::new();

    for (svc_id, row) in &merged {
        if let Some(targets) = deps_map.get(svc_id) {
            for target in targets {
                if target == svc_id {
                    continue;
                }
                if row.status == ServiceStatus::up {
                    *dependents_running.entry(target.clone()).or_insert(0) += 1;
                }
                deps.push(ServiceDependency {
                    id: format!("dep-{dep_seq}"),
                    service_id: svc_id.clone(),
                    target_id: target.clone(),
                });
                dep_seq += 1;
            }
        }
    }

    let mut records = Vec::with_capacity(merged.len());
    for (svc_id, row) in merged {
        let is_autostart = autostart_services.contains(&svc_id)
            || matches!(row.runlevel.as_str(), "default" | "boot" | "sysinit");
        let start_mode = if is_autostart {
            ServiceStartMode::auto
        } else {
            ServiceStartMode::manual
        };
        let (exit_code, exit_code_meaning) = if row.crashed {
            (1, "OpenRC service crashed".to_owned())
        } else {
            (0, String::new())
        };
        let depends_on_count = deps_map.get(&svc_id).map_or(0, |v| v.len() as u32);
        let desc = if row.runlevel.is_empty() {
            format!("OpenRC service `{svc_id}`")
        } else {
            format!("OpenRC service `{svc_id}` (runlevel: {})", row.runlevel)
        };

        records.push(ServiceRecord::from_atom(RawServiceAtom {
            id: svc_id.clone(),
            display_name: svc_id.clone(),
            description: desc,
            status: row.status,
            start_mode,
            service_kind: ServiceKind::own_process,
            pid: None,
            can_stop: row.status == ServiceStatus::up,
            exit_code,
            exit_code_meaning,
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::none,
            depends_on_count,
            dependents_running: dependents_running.get(&svc_id).copied().unwrap_or(0),
            working_set_mb: 0,
            listening_ports: 0,
            exposure: ServiceExposure::none,
            binary_path: format!("/etc/init.d/{svc_id}"),
            account: "root".to_owned(),
            caller_elevated,
        }));
    }

    (records, deps)
}

// ============================================================================
// SERVICE VERB PLANS & RECEIPTS (SYSTEMD + OPENRC)
// ============================================================================

pub fn native_service_commands(init: InitSystem, id: &str, verb: ServiceVerb) -> (String, String, &'static str) {
    match init {
        InitSystem::Systemd => {
            let action = format!("systemctl {} {id}", verb.as_str());
            let inspect = format!("systemctl status {id}");
            (action, inspect, "linux/systemd")
        }
        InitSystem::OpenRc => {
            let action = match verb {
                ServiceVerb::start => format!("rc-service {id} start"),
                ServiceVerb::stop => format!("rc-service {id} stop"),
                ServiceVerb::restart => format!("rc-service {id} restart"),
                ServiceVerb::enable => format!("rc-update add {id} default"),
                ServiceVerb::disable => format!("rc-update del {id} default"),
            };
            let inspect = format!("rc-service {id} status");
            (action, inspect, "linux/openrc")
        }
        InitSystem::Unknown => (
            format!("service {id} {}", verb.as_str()),
            format!("service {id} status"),
            "linux/unknown",
        ),
    }
}

/// Constructs a transactional `--dry-run` `MutationReceipt` plan for either `systemd` or `OpenRC`.
pub fn build_service_verb_plan(
    init: InitSystem,
    svc: &ServiceRecord,
    verb: ServiceVerb,
    blast_radius: Vec<String>,
) -> MutationReceipt {
    let expected = verb.expected_post_state_label().to_owned();
    let pre_status = match verb {
        ServiceVerb::enable | ServiceVerb::disable => format!("{:?}", svc.start_mode),
        ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
            format!("{:?}", svc.status)
        }
    };
    let (native_action, inspect_native, backend) = native_service_commands(init, &svc.id, verb);
    let blast_radius_count = blast_radius.len();
    let blast_suffix = if blast_radius_count > 0 {
        format!(
            "; blast radius: {} running dependent(s) [{}]",
            blast_radius_count,
            blast_radius.join(", ")
        )
    } else {
        String::new()
    };

    let outcome = if init == InitSystem::Unknown {
        ReceiptOutcome::unsupported_backend
    } else {
        ReceiptOutcome::planned_dry_run
    };

    MutationReceipt {
        domain: "services".to_owned(),
        entity_id: svc.id.clone(),
        verb: verb.as_str().to_owned(),
        dry_run: true,
        outcome,
        converged: false,
        backend: backend.to_owned(),
        elevation_required: svc.elevation_required,
        pre_status: pre_status.clone(),
        post_status: pre_status,
        expected_status: expected,
        elapsed_ms: 0,
        blast_radius_count,
        blast_radius,
        horizontal_routes: Vec::new(),
        message: format!(
            "Dry-run plan: would execute `{native_action}` ({}){blast_suffix}",
            if svc.elevation_required {
                "requires root/sudo elevation"
            } else {
                "authorized under current UID"
            }
        ),
        native_action,
        inspect_native,
    }
}

// ============================================================================
// LIVE LINUX COLLECTORS & MUTATION EXECUTION
// ============================================================================

fn exposure_rank(exp: ServiceExposure) -> u8 {
    match exp {
        ServiceExposure::none => 0,
        ServiceExposure::loopback => 1,
        ServiceExposure::lan => 2,
        ServiceExposure::wildcard => 3,
        ServiceExposure::public => 4,
    }
}

fn scope_to_service_exposure(scope: ExposureScope) -> ServiceExposure {
    match scope {
        ExposureScope::loopback => ServiceExposure::loopback,
        ExposureScope::lan => ServiceExposure::lan,
        ExposureScope::wildcard => ServiceExposure::wildcard,
        ExposureScope::public => ServiceExposure::public,
    }
}

fn build_pid_socket_summary() -> HashMap<u64, (u32, ServiceExposure)> {
    let mut map: HashMap<u64, (u32, ServiceExposure)> = HashMap::new();
    let Ok(sockets) = read_sockets() else {
        return map;
    };
    for sock in sockets {
        let Some(pid) = sock.pid else {
            continue;
        };
        if pid == 0
            || !matches!(sock.state, SocketState::listen | SocketState::bound)
        {
            continue;
        }
        let exp = scope_to_service_exposure(sock.exposure);
        let entry = map.entry(pid).or_insert((0, ServiceExposure::none));
        entry.0 = entry.0.saturating_add(1);
        if exposure_rank(exp) > exposure_rank(entry.1) {
            entry.1 = exp;
        }
    }
    map
}

const SYSTEMD_SHOW_PROPS: &str = "Id,Description,ActiveState,SubState,MainPID,UnitFileState,ExecMainStatus,Wants,Requires,TriggeredBy,Restart,ExecStart,User,MemoryCurrent,Type";

fn query_systemd_services_and_deps(
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<(Vec<ServiceRecord>, Vec<ServiceDependency>), S2Error> {
    let pid_sockets = build_pid_socket_summary();

    if let Some(key) = point_key {
        let unit = ensure_service_suffix(key);
        let out = Command::new("systemctl")
            .args(["show", &unit, "--no-pager", &format!("--property={SYSTEMD_SHOW_PROPS}")])
            .output()
            .map_err(|e| S2Error::Adapter(format!("failed to invoke systemctl show: {e}")))?;
        if !out.status.success() {
            return Ok((Vec::new(), Vec::new()));
        }
        let parsed = parse_systemd_show(&String::from_utf8_lossy(&out.stdout));
        // If systemd returned an unloaded/nonexistent stub with empty description & inactive & no unit_file_state, check LoadState if needed.
        let filtered: Vec<SystemdShowProps> = parsed
            .into_iter()
            .filter(|p| {
                !p.id.is_empty()
                    && (!p.unit_file_state.is_empty()
                        || !p.description.is_empty()
                        || p.active_state != "inactive")
            })
            .collect();
        return Ok(systemd_props_to_records(
            &filtered,
            caller_elevated,
            &pid_sockets,
        ));
    }

    // List all loaded services first, then batch-fetch rich properties with a single `systemctl show` call.
    let list_out = Command::new("systemctl")
        .args([
            "list-units",
            "--type=service",
            "--all",
            "--no-pager",
            "--no-legend",
        ])
        .output()
        .map_err(|e| S2Error::Adapter(format!("failed to invoke systemctl list-units: {e}")))?;
    if !list_out.status.success() {
        return Err(S2Error::Adapter(format!(
            "systemctl list-units failed: {}",
            String::from_utf8_lossy(&list_out.stderr).trim()
        )));
    }
    let unit_rows = parse_systemd_list_units(&String::from_utf8_lossy(&list_out.stdout));
    if unit_rows.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let unit_args: Vec<String> = unit_rows
        .iter()
        .map(|r| ensure_service_suffix(&r.id))
        .collect();

    let show_out = Command::new("systemctl")
        .arg("show")
        .arg("--no-pager")
        .arg(format!("--property={SYSTEMD_SHOW_PROPS}"))
        .args(&unit_args)
        .output();

    if let Ok(out) = show_out
        && out.status.success()
    {
        let parsed = parse_systemd_show(&String::from_utf8_lossy(&out.stdout));
        if !parsed.is_empty() {
            return Ok(systemd_props_to_records(
                &parsed,
                caller_elevated,
                &pid_sockets,
            ));
        }
    }

    // Fallback: synthesize directly from `list-units` rows if `systemctl show` batch failed.
    let fallback: Vec<SystemdShowProps> = unit_rows
        .into_iter()
        .map(|r| SystemdShowProps {
            id: r.id,
            description: r.description,
            active_state: r.active,
            sub_state: r.sub,
            ..SystemdShowProps::default()
        })
        .collect();
    Ok(systemd_props_to_records(
        &fallback,
        caller_elevated,
        &pid_sockets,
    ))
}

fn query_openrc_services_and_deps(
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<(Vec<ServiceRecord>, Vec<ServiceDependency>), S2Error> {
    let status_out = Command::new("rc-status")
        .arg("-a")
        .output()
        .map_err(|e| S2Error::Adapter(format!("failed to invoke rc-status -a: {e}")))?;

    let status_rows = if status_out.status.success() {
        parse_openrc_status(&String::from_utf8_lossy(&status_out.stdout))
    } else {
        Vec::new()
    };

    let mut autostart = HashSet::new();
    for rl in ["default", "boot", "sysinit"] {
        let dir = Path::new("/etc/runlevels").join(rl);
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                autostart.insert(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }

    let mut init_d_scripts = Vec::new();
    let mut deps_map = HashMap::new();
    if let Ok(entries) = fs::read_dir("/etc/init.d") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "README" || name == "functions.sh" {
                continue;
            }
            if let Ok(content) = fs::read_to_string(entry.path()) {
                let deps = parse_openrc_init_script_deps(&content);
                if !deps.is_empty() {
                    deps_map.insert(name.clone(), deps);
                }
            }
            init_d_scripts.push(name);
        }
    }

    let (mut records, deps) = openrc_rows_to_records(
        &status_rows,
        &autostart,
        &init_d_scripts,
        &deps_map,
        caller_elevated,
    );

    if let Some(key) = point_key {
        records.retain(|r| r.id.eq_ignore_ascii_case(key));
    }
    Ok((records, deps))
}

pub fn read_services(
    init: InitSystem,
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<Vec<ServiceRecord>, S2Error> {
    match init {
        InitSystem::Systemd => {
            let (svcs, _) = query_systemd_services_and_deps(point_key, caller_elevated)?;
            Ok(svcs)
        }
        InitSystem::OpenRc => {
            let (svcs, _) = query_openrc_services_and_deps(point_key, caller_elevated)?;
            Ok(svcs)
        }
        InitSystem::Unknown => Ok(Vec::new()),
    }
}

pub fn read_service_dependencies(
    init: InitSystem,
    caller_elevated: bool,
) -> Result<Vec<ServiceDependency>, S2Error> {
    match init {
        InitSystem::Systemd => {
            let (_, deps) = query_systemd_services_and_deps(None, caller_elevated)?;
            Ok(deps)
        }
        InitSystem::OpenRc => {
            let (_, deps) = query_openrc_services_and_deps(None, caller_elevated)?;
            Ok(deps)
        }
        InitSystem::Unknown => Ok(Vec::new()),
    }
}

fn compute_blast_radius(
    init: InitSystem,
    target_id: &str,
    verb: ServiceVerb,
    caller_elevated: bool,
) -> Vec<String> {
    if !matches!(
        verb,
        ServiceVerb::stop | ServiceVerb::restart | ServiceVerb::disable
    ) {
        return Vec::new();
    }
    let Ok(all_services) = read_services(init, None, caller_elevated) else {
        return Vec::new();
    };
    let Ok(deps) = read_service_dependencies(init, caller_elevated) else {
        return Vec::new();
    };
    let mut impacted: Vec<String> = deps
        .into_iter()
        .filter(|d| d.target_id.eq_ignore_ascii_case(target_id))
        .filter(|d| {
            all_services.iter().any(|s| {
                s.id.eq_ignore_ascii_case(&d.service_id) && s.status == ServiceStatus::up
            })
        })
        .map(|d| d.service_id)
        .collect();
    impacted.sort();
    impacted.dedup();
    impacted
}

fn status_matches_verb(svc: &ServiceRecord, verb: ServiceVerb) -> bool {
    match verb {
        ServiceVerb::start => svc.status == ServiceStatus::up,
        ServiceVerb::stop => svc.status == ServiceStatus::down,
        ServiceVerb::restart => svc.status == ServiceStatus::up,
        ServiceVerb::enable => svc.autostart,
        ServiceVerb::disable => svc.start_mode == ServiceStartMode::disabled || !svc.autostart,
    }
}

/// Plans (`dry_run = true`) or executes a lifecycle verb against `systemd` or `OpenRC`.
pub fn execute_service_verb(
    init: InitSystem,
    id: &str,
    verb: ServiceVerb,
    dry_run: bool,
    caller_elevated: bool,
) -> Result<MutationReceipt, S2Error> {
    let normalized_id = strip_service_suffix(id);
    let svcs = read_services(init, Some(&normalized_id), caller_elevated)?;
    let Some(svc) = svcs.first() else {
        return Err(S2Error::NotFound {
            domain: "services".to_owned(),
            id: id.to_owned(),
        });
    };

    let blast_radius = compute_blast_radius(init, &svc.id, verb, caller_elevated);
    let plan = build_service_verb_plan(init, svc, verb, blast_radius);
    if dry_run || init == InitSystem::Unknown {
        return Ok(plan);
    }

    // Check idempotent already-satisfied conditions (excluding restart which always cycles).
    if verb != ServiceVerb::restart && status_matches_verb(svc, verb) {
        return Ok(MutationReceipt {
            dry_run: false,
            outcome: ReceiptOutcome::already_satisfied,
            converged: true,
            message: format!(
                "Service `{}` is already in desired state `{}`",
                svc.id, plan.expected_status
            ),
            ..plan
        });
    }

    if svc.elevation_required {
        return Ok(MutationReceipt {
            dry_run: false,
            outcome: ReceiptOutcome::elevation_required,
            converged: false,
            message: format!(
                "Elevation required: run as root or via sudo to execute `{}`",
                plan.native_action
            ),
            ..plan
        });
    }

    let started = Instant::now();
    let cmd_result = match init {
        InitSystem::Systemd => Command::new("systemctl")
            .args([verb.as_str(), &ensure_service_suffix(&svc.id)])
            .output(),
        InitSystem::OpenRc => match verb {
            ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
                Command::new("rc-service")
                    .args([&svc.id, verb.as_str()])
                    .output()
            }
            ServiceVerb::enable => Command::new("rc-update")
                .args(["add", &svc.id, "default"])
                .output(),
            ServiceVerb::disable => Command::new("rc-update")
                .args(["del", &svc.id, "default"])
                .output(),
        },
        InitSystem::Unknown => unreachable!(),
    };

    let output = match cmd_result {
        Ok(o) => o,
        Err(e) => {
            return Ok(MutationReceipt {
                dry_run: false,
                outcome: ReceiptOutcome::failed,
                converged: false,
                elapsed_ms: started.elapsed().as_millis() as u64,
                message: format!("Failed to spawn `{}`: {e}", plan.native_action),
                ..plan
            });
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Ok(MutationReceipt {
            dry_run: false,
            outcome: ReceiptOutcome::failed,
            converged: false,
            elapsed_ms: started.elapsed().as_millis() as u64,
            message: format!(
                "`{}` exited with {:?}: {}",
                plan.native_action,
                output.status.code(),
                stderr
            ),
            ..plan
        });
    }

    // Poll briefly up to 3s for post-condition convergence.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut post_status = plan.post_status.clone();
    let mut converged = false;

    loop {
        if let Ok(after_list) = read_services(init, Some(&svc.id), caller_elevated)
            && let Some(after) = after_list.first()
        {
            post_status = match verb {
                ServiceVerb::enable | ServiceVerb::disable => format!("{:?}", after.start_mode),
                ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
                    format!("{:?}", after.status)
                }
            };
            if status_matches_verb(after, verb) {
                converged = true;
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let outcome = if converged {
        ReceiptOutcome::converged
    } else {
        ReceiptOutcome::timeout_unconverged
    };
    let message = if converged {
        format!(
            "Converged `{}` to `{}` via `{}` in {} ms",
            svc.id, post_status, plan.native_action, elapsed_ms
        )
    } else {
        format!(
            "Command `{}` succeeded but `{}` did not reach `{}` within timeout (observed `{}`)",
            plan.native_action, svc.id, plan.expected_status, post_status
        )
    };

    Ok(MutationReceipt {
        dry_run: false,
        outcome,
        converged,
        post_status,
        elapsed_ms,
        message,
        ..plan
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_systemd_list_units_including_failed_bullet() {
        let output = "\
  sshd.service            loaded active   running OpenBSD Secure Shell server
  NetworkManager.service  loaded active   running Network Manager
● postgresql.service      loaded failed   failed  PostgreSQL database server
  docker.service          loaded inactive dead    Docker Application Container Engine
";
        let rows = parse_systemd_list_units(output);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].id, "sshd");
        assert_eq!(rows[0].active, "active");
        assert_eq!(rows[0].description, "OpenBSD Secure Shell server");
        assert_eq!(rows[2].id, "postgresql");
        assert_eq!(rows[2].active, "failed");
        assert_eq!(rows[2].sub, "failed");
    }

    #[test]
    fn parses_systemd_show_builds_dependencies_and_dry_run_plan() {
        let show_output = "\
Id=sshd.service
Description=OpenBSD Secure Shell server
ActiveState=active
SubState=running
MainPID=1042
UnitFileState=enabled
ExecMainStatus=0
Wants=network-online.target
Requires=sysinit.target
TriggeredBy=sshd.socket
Restart=on-failure
ExecStart={ path=/usr/bin/sshd ; argv[]=/usr/bin/sshd -D ; ignore_errors=no }
User=
MemoryCurrent=16777216
Type=notify

Id=postgresql.service
Description=PostgreSQL database server
ActiveState=failed
SubState=failed
MainPID=0
UnitFileState=enabled
ExecMainStatus=137
Wants=sshd.service
Requires=
TriggeredBy=
Restart=always
ExecStart={ path=/usr/bin/postgres ; argv[]=/usr/bin/postgres -D /var/lib/postgres/data }
User=postgres
MemoryCurrent=18446744073709551615
Type=notify
";
        let parsed = parse_systemd_show(show_output);
        assert_eq!(parsed.len(), 2);

        let mut pid_sockets = HashMap::new();
        pid_sockets.insert(1042, (1, ServiceExposure::wildcard));

        let (records, deps) = systemd_props_to_records(&parsed, false, &pid_sockets);
        assert_eq!(records.len(), 2);

        let pg = records.iter().find(|r| r.id == "postgresql").expect("pg");
        assert_eq!(pg.status, ServiceStatus::down);
        assert!(pg.autostart);
        assert!(pg.crashed);
        assert_eq!(pg.exit_code, 137);
        assert!(pg.exit_code_meaning.contains("SIGKILL"));
        assert_eq!(pg.recovery_action, ServiceRecoveryAction::restart);
        assert_eq!(pg.account, "postgres");
        assert_eq!(pg.binary_path, "/usr/bin/postgres");

        let sshd = records.iter().find(|r| r.id == "sshd").expect("sshd");
        assert_eq!(sshd.status, ServiceStatus::up);
        assert!(sshd.trigger_started);
        assert_eq!(sshd.working_set_mb, 16);
        assert_eq!(sshd.listening_ports, 1);
        assert_eq!(sshd.exposure, ServiceExposure::wildcard);
        assert_eq!(sshd.account, "root");

        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].service_id, "postgresql");
        assert_eq!(deps[0].target_id, "sshd");

        let plan = build_service_verb_plan(
            InitSystem::Systemd,
            sshd,
            ServiceVerb::restart,
            vec!["app-worker".to_owned()],
        );
        assert!(plan.dry_run);
        assert_eq!(plan.outcome, ReceiptOutcome::planned_dry_run);
        assert_eq!(plan.backend, "linux/systemd");
        assert_eq!(plan.native_action, "systemctl restart sshd");
        assert_eq!(plan.inspect_native, "systemctl status sshd");
        assert_eq!(plan.blast_radius_count, 1);
        assert!(plan.elevation_required);
    }

    #[test]
    fn parses_openrc_status_deps_and_dry_run_plan() {
        let rc_status = "\
Runlevel: default
 crond                                                             [  started  ]
 sshd                                                              [  started  ]
 nginx                                                             [  crashed  ]
Runlevel: sysinit
 devfs                                                             [  started  ]
Dynamic Runlevel: hotplugged
";
        let rows = parse_openrc_status(rc_status);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].name, "crond");
        assert_eq!(rows[0].status, ServiceStatus::up);
        assert_eq!(rows[2].name, "nginx");
        assert_eq!(rows[2].status, ServiceStatus::down);
        assert!(rows[2].crashed);

        let init_script = r#"
#!/sbin/openrc-run
depend() {
    need net localmount
    use logger dns
}
"#;
        let script_deps = parse_openrc_init_script_deps(init_script);
        assert_eq!(script_deps, vec!["net", "localmount", "logger", "dns"]);

        let mut autostart = HashSet::new();
        autostart.insert("sshd".to_owned());
        autostart.insert("nginx".to_owned());
        let init_d = vec![
            "crond".to_owned(),
            "sshd".to_owned(),
            "nginx".to_owned(),
            "docker".to_owned(),
        ];
        let mut deps_map = HashMap::new();
        deps_map.insert("nginx".to_owned(), vec!["sshd".to_owned()]);

        let (records, deps) =
            openrc_rows_to_records(&rows, &autostart, &init_d, &deps_map, true);
        assert_eq!(records.len(), 5);
        assert_eq!(deps.len(), 1);

        let nginx = records.iter().find(|r| r.id == "nginx").expect("nginx");
        assert!(nginx.crashed);
        assert!(nginx.autostart);
        assert!(!nginx.elevation_required);

        let docker = records.iter().find(|r| r.id == "docker").expect("docker");
        assert_eq!(docker.status, ServiceStatus::down);
        assert!(!docker.autostart);

        let restart_plan = build_service_verb_plan(
            InitSystem::OpenRc,
            nginx,
            ServiceVerb::restart,
            Vec::new(),
        );
        assert_eq!(restart_plan.backend, "linux/openrc");
        assert_eq!(restart_plan.native_action, "rc-service nginx restart");
        assert_eq!(restart_plan.inspect_native, "rc-service nginx status");
        assert_eq!(restart_plan.outcome, ReceiptOutcome::planned_dry_run);

        let enable_plan = build_service_verb_plan(
            InitSystem::OpenRc,
            docker,
            ServiceVerb::enable,
            Vec::new(),
        );
        assert_eq!(enable_plan.native_action, "rc-update add docker default");
    }

    #[test]
    fn parses_alpine_324_openrc_supervise_daemon_status_rows() {
        let rc_status = "\
Runlevel: default
 sshd                                                              [  started  ]
 koi                                                   [  started 00:04:27 (0) ]
 sddm                                                  [  started 00:04:27 (0) ]
 worker                                                [  crashed 00:00:12 (3) ]
 updater                                              [  starting 00:00:02 (0) ]
 exporter                                             [  stopping 00:00:01 (0) ]
 chronyd                                                           [  stopped  ]
 docker                                                           [  inactive  ]
";
        let rows = parse_openrc_status(rc_status);
        assert_eq!(rows.len(), 8);

        assert_eq!(rows[0].name, "sshd");
        assert_eq!(rows[0].status, ServiceStatus::up);
        assert!(!rows[0].crashed);
        assert_eq!(rows[0].runlevel, "default");

        assert_eq!(rows[1].name, "koi");
        assert_eq!(rows[1].status, ServiceStatus::up);
        assert!(!rows[1].crashed);

        assert_eq!(rows[2].name, "sddm");
        assert_eq!(rows[2].status, ServiceStatus::up);
        assert!(!rows[2].crashed);

        assert_eq!(rows[3].name, "worker");
        assert_eq!(rows[3].status, ServiceStatus::down);
        assert!(rows[3].crashed);

        assert_eq!(rows[4].name, "updater");
        assert_eq!(rows[4].status, ServiceStatus::starting);
        assert!(!rows[4].crashed);

        assert_eq!(rows[5].name, "exporter");
        assert_eq!(rows[5].status, ServiceStatus::stopping);
        assert!(!rows[5].crashed);

        assert_eq!(rows[6].name, "chronyd");
        assert_eq!(rows[6].status, ServiceStatus::down);
        assert!(!rows[6].crashed);

        assert_eq!(rows[7].name, "docker");
        assert_eq!(rows[7].status, ServiceStatus::down);
        assert!(!rows[7].crashed);
    }
}
