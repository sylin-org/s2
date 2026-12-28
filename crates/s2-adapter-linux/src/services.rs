use crate::identity::InitSystem;
use crate::processes::parse_proc_pid_status;
use crate::sockets::read_sockets;
use s2_engine::S2Error;
use s2_spec::{
    DependencyRelation, ExposureScope, MutationReceipt, RawServiceAtom, ReceiptOutcome,
    ServiceDependency, ServiceExposure, ServiceImpactPlan, ServiceKind, ServiceRecord,
    ServiceRecoveryAction, ServiceStartMode, ServiceStatus, ServiceVerb, SocketState,
    plan_service_impact,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    pub result: String,
    pub wants: Vec<String>,
    pub requires: Vec<String>,
    pub binds_to: Vec<String>,
    pub part_of: Vec<String>,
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
        let line = trimmed.trim_start_matches(['●', '*', '×']).trim_start();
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
        let end = rest.find([';', '}', ' ']).unwrap_or(rest.len());
        return rest[..end].trim().to_owned();
    }
    trimmed.split_whitespace().next().unwrap_or("").to_owned()
}

/// Parses one or more `systemctl show` property blocks (separated by blank lines).
pub fn parse_systemd_show(output: &str) -> Vec<SystemdShowProps> {
    let mut results = Vec::new();
    let mut current = SystemdShowProps::default();
    let mut has_data = false;

    let flush =
        |cur: &mut SystemdShowProps, has_data: &mut bool, results: &mut Vec<SystemdShowProps>| {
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
            "Result" => current.result = val.trim().to_owned(),
            "Wants" => current.wants = parse_unit_list_prop(val),
            "Requires" => current.requires = parse_unit_list_prop(val),
            "BindsTo" => current.binds_to = parse_unit_list_prop(val),
            "PartOf" => current.part_of = parse_unit_list_prop(val),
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
        let mut targets: Vec<(String, DependencyRelation)> = Vec::new();
        let mut push_dep = |dep: &str, rel: DependencyRelation| {
            if dep == p.id {
                return;
            }
            if let Some((_, existing)) = targets.iter_mut().find(|(t, _)| t == dep) {
                *existing = existing.strongest(rel);
            } else {
                targets.push((dep.to_owned(), rel));
            }
        };
        for dep in p
            .requires
            .iter()
            .chain(p.binds_to.iter())
            .chain(p.part_of.iter())
        {
            push_dep(dep, DependencyRelation::Required);
        }
        for dep in &p.wants {
            push_dep(dep, DependencyRelation::Advisory);
        }
        depends_on_counts.insert(p.id.clone(), targets.len() as u32);
        let svc_running = running_set.contains(&p.id);
        for (target, relation) in targets {
            if svc_running {
                *dependents_running.entry(target.clone()).or_insert(0) += 1;
            }
            deps.push(ServiceDependency {
                id: format!("dep-{dep_seq}"),
                service_id: p.id.clone(),
                target_id: target,
                relation,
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

        // systemd units declaring `SuccessExitStatus=` (e.g. Ubuntu's `snapd.service` exiting
        // cleanly with status 42 when idle with zero snaps) record `Result=success` and
        // `ActiveState=inactive` alongside a non-zero `ExecMainStatus`. Never report clean
        // `Result=success` exits as crashes.
        let clean_systemd_success = p.result.eq_ignore_ascii_case("success")
            && !p.active_state.eq_ignore_ascii_case("failed");
        let (exit_code, exit_code_meaning) = if p.exec_main_status != 0 && !clean_systemd_success {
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

/// Parses `depend() { need ...; use ...; after ...; }` directives from an `/etc/init.d/<svc>` OpenRC script.
///
/// Maps `need` to [`DependencyRelation::Required`] and `use`/`after` to [`DependencyRelation::Advisory`].
pub fn parse_openrc_init_script_deps(script_content: &str) -> Vec<(String, DependencyRelation)> {
    let mut deps: Vec<(String, DependencyRelation)> = Vec::new();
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
        let parsed = if let Some(rest) = cleaned.strip_prefix("need ") {
            Some((rest, DependencyRelation::Required))
        } else {
            cleaned
                .strip_prefix("use ")
                .or_else(|| cleaned.strip_prefix("after "))
                .map(|rest| (rest, DependencyRelation::Advisory))
        };
        if let Some((rest, rel)) = parsed {
            for tok in rest.split_whitespace() {
                let dep = tok.trim_end_matches(';');
                if dep.is_empty() {
                    continue;
                }
                if let Some((_, existing)) = deps.iter_mut().find(|(d, _)| d == dep) {
                    *existing = existing.strongest(rel);
                } else {
                    deps.push((dep.to_owned(), rel));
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
    deps_map: &HashMap<String, Vec<(String, DependencyRelation)>>,
    caller_elevated: bool,
) -> (Vec<ServiceRecord>, Vec<ServiceDependency>) {
    let mut merged: BTreeMap<String, OpenRcStatusRow> = BTreeMap::new();
    for row in status_rows {
        merged.insert(row.name.clone(), row.clone());
    }
    for script in init_d_scripts {
        merged
            .entry(script.clone())
            .or_insert_with(|| OpenRcStatusRow {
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
            for (target, relation) in targets {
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
                    relation: *relation,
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
// RUNIT PURE PARSERS (VOID LINUX / ARTIX / DEVUAN)
// ============================================================================

const RUNIT_LOGGER_COMMS: &[&str] = &["vlogger", "svlogd", "multilog", "logger"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunitSvStatusRow {
    pub name: String,
    pub status: ServiceStatus,
    pub pid: Option<u64>,
    pub uptime_secs: Option<u64>,
    pub normally_up: bool,
    pub want_up: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunitProcEntry {
    pub pid: u64,
    pub ppid: u64,
    pub comm: String,
    pub cmdline: String,
    pub rss_kb: u64,
}

fn strip_shell_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn split_shell_commands(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b';' if !in_single && !in_double => {
                segments.push(line[start..i].trim());
                start = i + 1;
            }
            b'&' if !in_single && !in_double && i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                segments.push(line[start..i].trim());
                i += 1;
                start = i + 1;
            }
            b'|' if !in_single && !in_double && i + 1 < bytes.len() && bytes[i + 1] == b'|' => {
                segments.push(line[start..i].trim());
                i += 1;
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    segments.push(line[start..].trim());
    segments.into_iter().filter(|s| !s.is_empty()).collect()
}

fn is_shell_redirection(tok: &str) -> bool {
    if tok.starts_with('>') || tok.starts_with('<') {
        return true;
    }
    let rest = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.len() < tok.len() && (rest.starts_with('>') || rest.starts_with('<'))
}

fn is_bare_redirection_op(tok: &str) -> bool {
    let rest = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    matches!(rest, ">" | ">>" | "<" | "<<" | "<>" | ">|" | "&>" | "&>>")
}

fn strip_shell_quotes(tok: &str) -> &str {
    let trimmed = tok.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn normalize_runit_service_token(raw: &str) -> Option<String> {
    let cleaned = strip_shell_quotes(raw).trim_end_matches('/');
    if cleaned.is_empty()
        || cleaned.starts_with('-')
        || cleaned.starts_with('$')
        || is_shell_redirection(cleaned)
    {
        return None;
    }
    let name = cleaned.rsplit('/').next().unwrap_or("").trim();
    if name.is_empty() || name == "." || name == ".." || name.starts_with('$') {
        return None;
    }
    Some(name.to_owned())
}

fn chpst_flag_takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "-u" | "-U"
            | "-b"
            | "-e"
            | "-/"
            | "-C"
            | "-n"
            | "-l"
            | "-L"
            | "-m"
            | "-d"
            | "-o"
            | "-p"
            | "-f"
            | "-c"
            | "-t"
    )
}

fn extract_runit_exec_binary(tokens: &[&str]) -> Option<String> {
    if tokens.first().copied() != Some("exec") {
        return None;
    }
    let mut i = 1usize;
    while i < tokens.len() {
        let tok = tokens[i];
        if is_bare_redirection_op(tok) {
            i += 2;
            continue;
        }
        if is_shell_redirection(tok) {
            i += 1;
            continue;
        }
        let cleaned = strip_shell_quotes(tok);
        let base = cleaned.rsplit('/').next().unwrap_or(cleaned);
        match base {
            "chpst" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    if tokens[i] == "--" {
                        i += 1;
                        break;
                    }
                    if chpst_flag_takes_value(tokens[i]) {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            "env" => {
                i += 1;
                while i < tokens.len() {
                    if tokens[i] == "--" {
                        i += 1;
                        break;
                    }
                    if tokens[i] == "-u" {
                        i += 2;
                        continue;
                    }
                    if tokens[i].starts_with('-') {
                        i += 1;
                        continue;
                    }
                    if tokens[i].contains('=') && !tokens[i].starts_with('/') {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            "setsid" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    if tokens[i] == "--" {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            _ => break,
        }
    }

    let candidate = strip_shell_quotes(tokens.get(i)?);
    if candidate.is_empty()
        || is_shell_redirection(candidate)
        || candidate.starts_with('-')
        || candidate == "|"
    {
        return None;
    }
    Some(candidate.to_owned())
}

fn extract_runit_sv_deps(tokens: &[&str], deps: &mut Vec<String>) {
    let Some(first) = tokens.first() else {
        return;
    };
    let first_base = strip_shell_quotes(first).rsplit('/').next().unwrap_or("");
    if first_base != "sv" {
        return;
    }

    let mut i = 1usize;
    while i < tokens.len() && tokens[i].starts_with('-') {
        if tokens[i] == "-w" {
            i += 2;
        } else {
            i += 1;
        }
    }

    let Some(&subcmd) = tokens.get(i) else {
        return;
    };
    if !matches!(subcmd, "check" | "start") {
        return;
    }
    i += 1;

    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "|" || is_shell_redirection(tok) {
            break;
        }
        if tok == "-w" {
            i += 2;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        if let Some(dep) = normalize_runit_service_token(tok)
            && !deps.iter().any(|existing| existing == &dep)
        {
            deps.push(dep);
        }
        i += 1;
    }
}

/// Parses a `runit` `/etc/sv/<name>/run` script into `(binary_path, dependency_service_names)`.
///
/// Extracts `binary_path` from the final `exec ...` command (ignoring redirections like
/// `exec 2>&1` and stripping simple `chpst`/`env`/`setsid` prefixes) and extracts dependencies
/// from `sv check <dep>` / `sv start <dep>` lines.
pub fn parse_runit_run_script(script_content: &str) -> (Option<String>, Vec<String>) {
    let mut binary_path: Option<String> = None;
    let mut deps: Vec<String> = Vec::new();

    for raw_line in script_content.lines() {
        let code = strip_shell_comment(raw_line).trim();
        if code.is_empty() {
            continue;
        }
        for segment in split_shell_commands(code) {
            let tokens: Vec<&str> = segment.split_whitespace().collect();
            if tokens.is_empty() {
                continue;
            }
            extract_runit_sv_deps(&tokens, &mut deps);
            if let Some(bin) = extract_runit_exec_binary(&tokens) {
                binary_path = Some(bin);
            }
        }
    }

    (binary_path, deps)
}

/// Parses `sv status /var/service/*` stdout lines (typically available when running as root).
pub fn parse_runit_sv_status_output(output: &str) -> Vec<RunitSvStatusRow> {
    let mut rows = Vec::new();

    for raw_line in output.lines() {
        let primary = raw_line.split(';').next().unwrap_or("").trim();
        if primary.is_empty() {
            continue;
        }
        let mut parts = primary.splitn(3, ':');
        let (Some(state_raw), Some(svc_path_raw), Some(details_raw)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };

        let status = match state_raw.trim().to_ascii_lowercase().as_str() {
            "run" => ServiceStatus::up,
            "down" => ServiceStatus::down,
            "finish" => ServiceStatus::stopping,
            _ => continue,
        };

        let name = svc_path_raw
            .trim()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if name.is_empty() {
            continue;
        }

        let details = details_raw.trim();
        let pid = details.find("(pid ").and_then(|idx| {
            let rest = &details[idx + 5..];
            let end = rest.find(')')?;
            rest[..end].trim().parse::<u64>().ok()
        });
        let uptime_secs = details
            .split(|c: char| c.is_whitespace() || c == ',')
            .find_map(|tok| tok.strip_suffix('s')?.parse::<u64>().ok());
        let normally_up = details.contains("normally up");
        let want_up = details.contains("want up");

        rows.push(RunitSvStatusRow {
            name,
            status,
            pid,
            uptime_secs,
            normally_up,
            want_up,
        });
    }

    rows
}

fn extract_runsv_service_name(entry: &RunitProcEntry) -> Option<String> {
    if entry.comm != "runsv" {
        return None;
    }
    let mut parts = entry.cmdline.split_whitespace();
    let argv0 = parts.next()?;
    if argv0 != "runsv" && !argv0.ends_with("/runsv") {
        return None;
    }
    let svc_arg = parts.next()?.trim_end_matches('/');
    let name = svc_arg.rsplit('/').next().unwrap_or("").trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_owned())
    }
}

/// Resolves live `runit` service PIDs and RSS MiB purely from `/proc` process entries.
///
/// On Void Linux, `/run/runit/supervise.<name>` is `0700 root:root`, causing unprivileged
/// `sv status` to fail with `access denied`. Scanning `runsv <svc_name>` supervisors and
/// pairing each with its direct non-logger child gives exact PID and RSS without elevation.
pub fn resolve_runit_from_proc(procs: &[RunitProcEntry]) -> HashMap<String, (u64, u64)> {
    let mut supervisors: Vec<(u64, String)> = Vec::new();
    for proc_entry in procs {
        if let Some(svc_name) = extract_runsv_service_name(proc_entry) {
            supervisors.push((proc_entry.pid, svc_name));
        }
    }

    let mut resolved = HashMap::new();
    for (runsv_pid, svc_name) in supervisors {
        let mut children: Vec<&RunitProcEntry> = procs
            .iter()
            .filter(|p| {
                p.ppid == runsv_pid
                    && !RUNIT_LOGGER_COMMS
                        .iter()
                        .any(|logger| p.comm.eq_ignore_ascii_case(logger))
            })
            .collect();
        children.sort_by_key(|c| c.pid);
        if let Some(child) = children.first() {
            resolved.insert(svc_name, (child.pid, child.rss_kb / 1024));
        }
    }

    resolved
}

/// Synthesizes S² `ServiceRecord`s and `ServiceDependency` edges for a `runit` host from
/// `/etc/sv`, `/var/service`, optional root `sv status` output, and `/proc` supervisor fallback.
pub fn runit_records_from_data(
    installed: &[String],
    enabled: &HashSet<String>,
    sv_status_rows: &[RunitSvStatusRow],
    proc_resolved: &HashMap<String, (u64, u64)>,
    script_meta: &HashMap<String, (Option<String>, Vec<String>)>,
    pid_sockets: &HashMap<u64, (u32, ServiceExposure)>,
    caller_elevated: bool,
) -> (Vec<ServiceRecord>, Vec<ServiceDependency>) {
    let mut all_names: BTreeSet<String> = BTreeSet::new();
    for name in installed {
        all_names.insert(name.clone());
    }
    for name in enabled {
        all_names.insert(name.clone());
    }
    for row in sv_status_rows {
        all_names.insert(row.name.clone());
    }
    for name in proc_resolved.keys() {
        all_names.insert(name.clone());
    }

    let sv_map: HashMap<&str, &RunitSvStatusRow> = sv_status_rows
        .iter()
        .map(|row| (row.name.as_str(), row))
        .collect();
    let has_observability = !sv_status_rows.is_empty() || !proc_resolved.is_empty();

    let mut resolved_state: HashMap<String, (ServiceStatus, Option<u64>, u64)> =
        HashMap::with_capacity(all_names.len());
    let mut running_set: HashSet<String> = HashSet::new();

    for svc_id in &all_names {
        let (status, pid, working_set_mb) = if let Some(row) = sv_map.get(svc_id.as_str()) {
            let proc_info = proc_resolved.get(svc_id).copied();
            let pid = row.pid.or_else(|| {
                if row.status == ServiceStatus::up {
                    proc_info.map(|(p, _)| p)
                } else {
                    None
                }
            });
            let rss_mb = if row.status == ServiceStatus::up {
                proc_info.map_or(0, |(_, rss)| rss)
            } else {
                0
            };
            (row.status, pid, rss_mb)
        } else if let Some(&(pid, rss_mb)) = proc_resolved.get(svc_id) {
            (ServiceStatus::up, Some(pid), rss_mb)
        } else {
            (ServiceStatus::down, None, 0)
        };

        if status == ServiceStatus::up {
            running_set.insert(svc_id.clone());
        }
        resolved_state.insert(svc_id.clone(), (status, pid, working_set_mb));
    }

    let mut deps = Vec::new();
    let mut dep_seq = 0usize;
    let mut depends_on_counts: HashMap<String, u32> = HashMap::new();
    let mut dependents_running: HashMap<String, u32> = HashMap::new();

    for svc_id in &all_names {
        let mut targets: Vec<String> = Vec::new();
        if let Some((_, raw_deps)) = script_meta.get(svc_id) {
            for dep in raw_deps {
                if dep != svc_id && !targets.contains(dep) {
                    targets.push(dep.clone());
                }
            }
        }
        depends_on_counts.insert(svc_id.clone(), targets.len() as u32);
        let svc_running = running_set.contains(svc_id);
        for target in targets {
            if svc_running {
                *dependents_running.entry(target.clone()).or_insert(0) += 1;
            }
            deps.push(ServiceDependency {
                id: format!("dep-{dep_seq}"),
                service_id: svc_id.clone(),
                target_id: target,
                relation: DependencyRelation::Required,
            });
            dep_seq += 1;
        }
    }

    let mut records = Vec::with_capacity(all_names.len());
    for svc_id in all_names {
        let (status, pid, working_set_mb) =
            resolved_state
                .get(&svc_id)
                .copied()
                .unwrap_or((ServiceStatus::down, None, 0));
        let is_enabled = enabled.contains(&svc_id);
        let start_mode = if is_enabled {
            ServiceStartMode::auto
        } else {
            ServiceStartMode::disabled
        };

        let (exit_code, exit_code_meaning) =
            if is_enabled && status == ServiceStatus::down && has_observability {
                (1, "runit enabled service is not running".to_owned())
            } else {
                (0, String::new())
            };

        let (listening_ports, exposure) = pid
            .and_then(|pid_val| pid_sockets.get(&pid_val).copied())
            .unwrap_or((0, ServiceExposure::none));

        let binary_path = script_meta
            .get(&svc_id)
            .and_then(|(bin, _)| bin.clone())
            .unwrap_or_else(|| format!("/etc/sv/{svc_id}/run"));

        let description = if is_enabled {
            format!("runit service `{svc_id}` (enabled)")
        } else {
            format!("runit service `{svc_id}` (disabled)")
        };

        records.push(ServiceRecord::from_atom(RawServiceAtom {
            id: svc_id.clone(),
            display_name: svc_id.clone(),
            description,
            status,
            start_mode,
            service_kind: ServiceKind::own_process,
            pid,
            can_stop: status == ServiceStatus::up,
            exit_code,
            exit_code_meaning,
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::restart,
            depends_on_count: depends_on_counts.get(&svc_id).copied().unwrap_or(0),
            dependents_running: dependents_running.get(&svc_id).copied().unwrap_or(0),
            working_set_mb,
            listening_ports,
            exposure,
            binary_path,
            account: "root".to_owned(),
            caller_elevated,
        }));
    }

    (records, deps)
}

/// Scans `/proc/<pid>/{status,cmdline}` purely in Rust to build [`RunitProcEntry`] rows.
pub fn scan_runit_proc_entries(proc_root: &Path) -> Vec<RunitProcEntry> {
    let Ok(entries) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut procs = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Ok(pid) = fname.to_string_lossy().parse::<u64>() else {
            continue;
        };
        let proc_dir = entry.path();
        let Ok(status_raw) = fs::read_to_string(proc_dir.join("status")) else {
            continue;
        };
        let Some(parsed) = parse_proc_pid_status(&status_raw) else {
            continue;
        };
        let cmdline = fs::read(proc_dir.join("cmdline"))
            .ok()
            .map(|bytes| {
                let normalized: Vec<u8> = bytes
                    .into_iter()
                    .map(|b| if b == 0 { b' ' } else { b })
                    .collect();
                String::from_utf8_lossy(&normalized).trim().to_owned()
            })
            .unwrap_or_default();

        procs.push(RunitProcEntry {
            pid,
            ppid: parsed.ppid,
            comm: parsed.name,
            cmdline,
            rss_kb: parsed.vm_rss_kb,
        });
    }
    procs
}

// ============================================================================
// SERVICE VERB PLANS & RECEIPTS (SYSTEMD + OPENRC + RUNIT)
// ============================================================================

pub fn native_service_commands(
    init: InitSystem,
    id: &str,
    verb: ServiceVerb,
) -> (String, String, &'static str) {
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
        InitSystem::Runit => {
            let action = match verb {
                ServiceVerb::start => format!("sv start {id}"),
                ServiceVerb::stop => format!("sv stop {id}"),
                ServiceVerb::restart => format!("sv restart {id}"),
                ServiceVerb::enable => format!("ln -s /etc/sv/{id} /var/service/{id}"),
                ServiceVerb::disable => format!("rm -f /var/service/{id}"),
            };
            let inspect = format!("sv status {id}");
            (action, inspect, "linux/runit")
        }
        InitSystem::S6 | InitSystem::Unknown => (
            format!("service {id} {}", verb.as_str()),
            format!("service {id} status"),
            "linux/unknown",
        ),
    }
}

/// Constructs a transactional `--dry-run` `MutationReceipt` plan for `systemd`, `OpenRC`, or `runit`.
pub fn build_service_verb_plan(
    init: InitSystem,
    svc: &ServiceRecord,
    verb: ServiceVerb,
    impact: ServiceImpactPlan,
) -> MutationReceipt {
    let expected = verb.expected_post_state_label().to_owned();
    let pre_status = match verb {
        ServiceVerb::enable | ServiceVerb::disable => format!("{:?}", svc.start_mode),
        ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
            format!("{:?}", svc.status)
        }
    };
    let (native_action, inspect_native, backend) = native_service_commands(init, &svc.id, verb);
    let blast_radius: Vec<String> = impact.primary_confirmed().to_vec();
    let blast_radius_count = blast_radius.len();
    let impact_suffix = impact
        .summary_clause()
        .map(|clause| format!("; {clause}"))
        .unwrap_or_default();

    let outcome = if matches!(init, InitSystem::Unknown | InitSystem::S6) {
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
        impact: Some(impact),
        horizontal_routes: Vec::new(),
        message: format!(
            "Dry-run plan: would execute `{native_action}` ({}){impact_suffix}",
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
        if pid == 0 || !matches!(sock.state, SocketState::listen | SocketState::bound) {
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

type ServicesAndDeps = (Vec<ServiceRecord>, Result<Vec<ServiceDependency>, String>);

const SYSTEMD_SHOW_PROPS: &str = "Id,Description,ActiveState,SubState,MainPID,UnitFileState,ExecMainStatus,Result,Wants,Requires,BindsTo,PartOf,TriggeredBy,Restart,ExecStart,User,MemoryCurrent,Type";

fn query_systemd_services_and_deps(
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<ServicesAndDeps, S2Error> {
    let pid_sockets = build_pid_socket_summary();

    if let Some(key) = point_key {
        let unit = ensure_service_suffix(key);
        let out = Command::new("systemctl")
            .args([
                "show",
                &unit,
                "--no-pager",
                &format!("--property={SYSTEMD_SHOW_PROPS}"),
            ])
            .output()
            .map_err(|e| S2Error::Adapter(format!("failed to invoke systemctl show: {e}")))?;
        if !out.status.success() {
            return Ok((Vec::new(), Ok(Vec::new())));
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
        let (records, deps) = systemd_props_to_records(&filtered, caller_elevated, &pid_sockets);
        return Ok((records, Ok(deps)));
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
        return Ok((Vec::new(), Ok(Vec::new())));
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

    let show_err = match show_out {
        Ok(out) if out.status.success() => {
            let parsed = parse_systemd_show(&String::from_utf8_lossy(&out.stdout));
            if !parsed.is_empty() {
                let (records, deps) =
                    systemd_props_to_records(&parsed, caller_elevated, &pid_sockets);
                return Ok((records, Ok(deps)));
            }
            "systemctl show returned empty unit property output".to_owned()
        }
        Ok(out) => format!(
            "systemctl show failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(e) => format!("failed to invoke systemctl show: {e}"),
    };

    // Fallback: synthesize service rows directly from `list-units`, but report dependency lookup as unavailable.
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
    let (records, _) = systemd_props_to_records(&fallback, caller_elevated, &pid_sockets);
    Ok((records, Err(show_err)))
}

fn query_openrc_services_and_deps(
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<ServicesAndDeps, S2Error> {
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
    let init_d_err = match fs::read_dir("/etc/init.d") {
        Ok(entries) => {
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
            None
        }
        Err(e) => Some(format!(
            "failed to read /etc/init.d for OpenRC dependencies: {e}"
        )),
    };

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
    let deps_res = match init_d_err {
        Some(err) => Err(err),
        None => Ok(deps),
    };
    Ok((records, deps_res))
}

fn query_runit_services_and_deps(
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<ServicesAndDeps, S2Error> {
    let pid_sockets = build_pid_socket_summary();

    let mut installed = Vec::new();
    let mut script_meta: HashMap<String, (Option<String>, Vec<String>)> = HashMap::new();
    let etc_sv_err = match fs::read_dir("/etc/sv") {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let run_path = entry.path().join("run");
                if !run_path.is_file() {
                    continue;
                }
                if let Ok(content) = fs::read_to_string(&run_path) {
                    script_meta.insert(name.clone(), parse_runit_run_script(&content));
                }
                installed.push(name);
            }
            None
        }
        Err(e) => Some(format!("failed to read /etc/sv: {e}")),
    };

    let mut enabled = HashSet::new();
    let var_svc_err = match fs::read_dir("/var/service") {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                if !script_meta.contains_key(&name) {
                    let run_path = entry.path().join("run");
                    if let Ok(content) = fs::read_to_string(&run_path) {
                        script_meta.insert(name.clone(), parse_runit_run_script(&content));
                    }
                }
                enabled.insert(name);
            }
            None
        }
        Err(e) => Some(format!("failed to read /var/service: {e}")),
    };

    let proc_entries = scan_runit_proc_entries(Path::new("/proc"));
    let proc_resolved = resolve_runit_from_proc(&proc_entries);

    let sv_status_rows = if caller_elevated && !enabled.is_empty() {
        let mut svc_paths: Vec<String> = enabled
            .iter()
            .map(|name| format!("/var/service/{name}"))
            .collect();
        svc_paths.sort();
        match Command::new("sv").arg("status").args(&svc_paths).output() {
            Ok(out) => parse_runit_sv_status_output(&String::from_utf8_lossy(&out.stdout)),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let (mut records, deps) = runit_records_from_data(
        &installed,
        &enabled,
        &sv_status_rows,
        &proc_resolved,
        &script_meta,
        &pid_sockets,
        caller_elevated,
    );

    if let Some(key) = point_key {
        records.retain(|r| r.id.eq_ignore_ascii_case(key));
    }
    let deps_res = match (etc_sv_err, var_svc_err) {
        (Some(e1), Some(e2)) => Err(format!("runit service directories unreadable ({e1}; {e2})")),
        _ => Ok(deps),
    };
    Ok((records, deps_res))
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
        InitSystem::Runit => {
            let (svcs, _) = query_runit_services_and_deps(point_key, caller_elevated)?;
            Ok(svcs)
        }
        InitSystem::S6 | InitSystem::Unknown => Err(S2Error::CapabilityUnavailable {
            namespace: "system.service.inventory".into(),
            host: "linux".into(),
            reason: format!("No service inventory provider for {} init", init.as_str()),
            siblings: vec!["system.process.inventory".into()],
        }),
    }
}

pub fn read_service_dependencies(
    init: InitSystem,
    caller_elevated: bool,
) -> Result<Vec<ServiceDependency>, S2Error> {
    match init {
        InitSystem::Systemd => {
            let (_, deps) = query_systemd_services_and_deps(None, caller_elevated)?;
            deps.map_err(S2Error::Adapter)
        }
        InitSystem::OpenRc => {
            let (_, deps) = query_openrc_services_and_deps(None, caller_elevated)?;
            deps.map_err(S2Error::Adapter)
        }
        InitSystem::Runit => {
            let (_, deps) = query_runit_services_and_deps(None, caller_elevated)?;
            deps.map_err(S2Error::Adapter)
        }
        InitSystem::S6 | InitSystem::Unknown => Err(S2Error::CapabilityUnavailable {
            namespace: "system.service.inventory".into(),
            host: "linux".into(),
            reason: format!("No service inventory provider for {} init", init.as_str()),
            siblings: vec!["system.process.inventory".into()],
        }),
    }
}

fn compute_service_impact(
    init: InitSystem,
    target_id: &str,
    verb: ServiceVerb,
    caller_elevated: bool,
) -> ServiceImpactPlan {
    if !matches!(
        verb,
        ServiceVerb::stop | ServiceVerb::restart | ServiceVerb::disable
    ) {
        return plan_service_impact(target_id, verb, &[], Ok(&[]));
    }

    let queried = match init {
        InitSystem::Systemd => query_systemd_services_and_deps(None, caller_elevated),
        InitSystem::OpenRc => query_openrc_services_and_deps(None, caller_elevated),
        InitSystem::Runit => query_runit_services_and_deps(None, caller_elevated),
        InitSystem::S6 | InitSystem::Unknown => {
            return ServiceImpactPlan::unavailable(
                target_id,
                verb,
                "unsupported Linux init system; cannot enumerate service dependencies",
            );
        }
    };

    match queried {
        Ok((all_services, Ok(deps))) => {
            plan_service_impact(target_id, verb, &all_services, Ok(&deps))
        }
        Ok((all_services, Err(reason))) => {
            plan_service_impact(target_id, verb, &all_services, Err(reason))
        }
        Err(err) => plan_service_impact(target_id, verb, &[], Err(err.to_string())),
    }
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

/// Plans (`dry_run = true`) or executes a lifecycle verb against `systemd`, `OpenRC`, or `runit`.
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

    let impact = compute_service_impact(init, &svc.id, verb, caller_elevated);
    execute_service_verb_with(
        init,
        svc,
        verb,
        dry_run,
        impact,
        run_native_linux_service_cmd,
        |svc_id| read_services(init, Some(svc_id), caller_elevated),
    )
}

fn run_native_linux_service_cmd(
    init: InitSystem,
    svc_id: &str,
    verb: ServiceVerb,
) -> std::io::Result<std::process::Output> {
    match init {
        InitSystem::Systemd => Command::new("systemctl")
            .args([verb.as_str(), &ensure_service_suffix(svc_id)])
            .output(),
        InitSystem::OpenRc => match verb {
            ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
                Command::new("rc-service")
                    .args([svc_id, verb.as_str()])
                    .output()
            }
            ServiceVerb::enable => Command::new("rc-update")
                .args(["add", svc_id, "default"])
                .output(),
            ServiceVerb::disable => Command::new("rc-update")
                .args(["del", svc_id, "default"])
                .output(),
        },
        InitSystem::Runit => match verb {
            ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
                Command::new("sv").args([verb.as_str(), svc_id]).output()
            }
            ServiceVerb::enable => Command::new("ln")
                .args([
                    "-s",
                    &format!("/etc/sv/{svc_id}"),
                    &format!("/var/service/{svc_id}"),
                ])
                .output(),
            ServiceVerb::disable => Command::new("rm")
                .args(["-f", &format!("/var/service/{svc_id}")])
                .output(),
        },
        InitSystem::S6 | InitSystem::Unknown => unreachable!(),
    }
}

fn execute_service_verb_with<FRun, FRead>(
    init: InitSystem,
    svc: &ServiceRecord,
    verb: ServiceVerb,
    dry_run: bool,
    impact: ServiceImpactPlan,
    mut run_cmd: FRun,
    mut read_after: FRead,
) -> Result<MutationReceipt, S2Error>
where
    FRun: FnMut(InitSystem, &str, ServiceVerb) -> std::io::Result<std::process::Output>,
    FRead: FnMut(&str) -> Result<Vec<ServiceRecord>, S2Error>,
{
    let plan = build_service_verb_plan(init, svc, verb, impact);
    if dry_run || matches!(init, InitSystem::Unknown | InitSystem::S6) {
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
    let cmd_result = run_cmd(init, &svc.id, verb);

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
        if let Ok(after_list) = read_after(&svc.id)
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
        assert_eq!(deps[0].relation, DependencyRelation::Advisory);

        let impact = ServiceImpactPlan {
            target_id: "sshd".to_owned(),
            verb: ServiceVerb::restart,
            coverage: s2_spec::CoverageState::Available,
            coverage_reason: None,
            immediate_confirmed: vec!["app-worker".to_owned()],
            immediate_potential: Vec::new(),
            next_boot_confirmed: Vec::new(),
            next_boot_potential: Vec::new(),
        };
        let plan = build_service_verb_plan(InitSystem::Systemd, sshd, ServiceVerb::restart, impact);
        assert!(plan.dry_run);
        assert_eq!(plan.outcome, ReceiptOutcome::planned_dry_run);
        assert_eq!(plan.backend, "linux/systemd");
        assert_eq!(plan.native_action, "systemctl restart sshd");
        assert_eq!(plan.inspect_native, "systemctl status sshd");
        assert_eq!(plan.blast_radius_count, 1);
        assert_eq!(plan.blast_radius, vec!["app-worker"]);
        assert!(plan.impact.is_some());
        assert!(plan.message.contains("immediate confirmed: 1 [app-worker]"));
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
    after firewall
}
"#;
        let script_deps = parse_openrc_init_script_deps(init_script);
        assert_eq!(
            script_deps,
            vec![
                ("net".to_owned(), DependencyRelation::Required),
                ("localmount".to_owned(), DependencyRelation::Required),
                ("logger".to_owned(), DependencyRelation::Advisory),
                ("dns".to_owned(), DependencyRelation::Advisory),
                ("firewall".to_owned(), DependencyRelation::Advisory),
            ]
        );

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
        deps_map.insert(
            "nginx".to_owned(),
            vec![("sshd".to_owned(), DependencyRelation::Required)],
        );

        let (records, deps) = openrc_rows_to_records(&rows, &autostart, &init_d, &deps_map, true);
        assert_eq!(records.len(), 5);
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].relation, DependencyRelation::Required);

        let nginx = records.iter().find(|r| r.id == "nginx").expect("nginx");
        assert!(nginx.crashed);
        assert!(nginx.autostart);
        assert!(!nginx.elevation_required);

        let docker = records.iter().find(|r| r.id == "docker").expect("docker");
        assert_eq!(docker.status, ServiceStatus::down);
        assert!(!docker.autostart);

        let restart_impact =
            plan_service_impact("nginx", ServiceVerb::restart, &records, Ok(&deps));
        let restart_plan = build_service_verb_plan(
            InitSystem::OpenRc,
            nginx,
            ServiceVerb::restart,
            restart_impact,
        );
        assert_eq!(restart_plan.backend, "linux/openrc");
        assert_eq!(restart_plan.native_action, "rc-service nginx restart");
        assert_eq!(restart_plan.inspect_native, "rc-service nginx status");
        assert_eq!(restart_plan.outcome, ReceiptOutcome::planned_dry_run);

        let enable_impact = plan_service_impact("docker", ServiceVerb::enable, &records, Ok(&deps));
        let enable_plan = build_service_verb_plan(
            InitSystem::OpenRc,
            docker,
            ServiceVerb::enable,
            enable_impact,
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

    #[test]
    fn parses_void_runit_run_scripts_binaries_and_dependencies() {
        let sshd_run = "\
#!/bin/sh
exec 2>&1
ssh-keygen -A >/dev/null 2>&1 # generate host keys
[ -r conf ] && . ./conf
exec /usr/bin/sshd -D $OPTS
";
        let (sshd_bin, sshd_deps) = parse_runit_run_script(sshd_run);
        assert_eq!(sshd_bin.as_deref(), Some("/usr/bin/sshd"));
        assert!(sshd_deps.is_empty());

        let nm_run = "\
#!/bin/sh
exec 2>&1
sv check dbus >/dev/null || exit 1
exec NetworkManager -n > /dev/null 2>&1
";
        let (nm_bin, nm_deps) = parse_runit_run_script(nm_run);
        assert_eq!(nm_bin.as_deref(), Some("NetworkManager"));
        assert_eq!(nm_deps, vec!["dbus"]);

        let chrony_run = "\
#!/bin/sh
exec 2>&1
sv -w 5 check udevd >/dev/null || exit 1
sv start dbus >/dev/null 2>&1
exec chpst -u _chrony:_chrony chronyd -n -u _chrony ${OPTS}
";
        let (chrony_bin, chrony_deps) = parse_runit_run_script(chrony_run);
        assert_eq!(chrony_bin.as_deref(), Some("chronyd"));
        assert_eq!(chrony_deps, vec!["udevd", "dbus"]);

        let env_setsid_run = "\
#!/bin/sh
exec 2>&1
exec setsid env -i PATH=/usr/bin /usr/sbin/lightdm
";
        let (ldm_bin, ldm_deps) = parse_runit_run_script(env_setsid_run);
        assert_eq!(ldm_bin.as_deref(), Some("/usr/sbin/lightdm"));
        assert!(ldm_deps.is_empty());
    }

    #[test]
    fn resolves_void_runit_services_from_proc_skipping_loggers_when_sv_status_denied() {
        // Simulates Void Linux where `/run/runit/supervise.*` is 0700 root:root so unprivileged
        // `sv status /var/service/*` returns only `warning: ... access denied`.
        let denied_sv = "\
warning: /var/service/NetworkManager: unable to open supervise/ok: access denied
warning: /var/service/dbus: unable to open supervise/ok: access denied
warning: /var/service/sshd: unable to open supervise/ok: access denied
";
        assert!(parse_runit_sv_status_output(denied_sv).is_empty());

        let procs = vec![
            // runsvdir
            RunitProcEntry {
                pid: 200,
                ppid: 1,
                comm: "runsvdir".to_owned(),
                cmdline: "runsvdir -P /run/runit/runsvdir/current".to_owned(),
                rss_kb: 1024,
            },
            // NetworkManager + vlogger
            RunitProcEntry {
                pid: 301,
                ppid: 200,
                comm: "runsv".to_owned(),
                cmdline: "runsv NetworkManager".to_owned(),
                rss_kb: 512,
            },
            RunitProcEntry {
                pid: 401,
                ppid: 301,
                comm: "vlogger".to_owned(),
                cmdline: "vlogger -t NetworkManager".to_owned(),
                rss_kb: 256,
            },
            RunitProcEntry {
                pid: 402,
                ppid: 301,
                comm: "NetworkManager".to_owned(),
                cmdline: "NetworkManager -n".to_owned(),
                rss_kb: 24_576,
            },
            // dbus + svlogd
            RunitProcEntry {
                pid: 302,
                ppid: 200,
                comm: "runsv".to_owned(),
                cmdline: "runsv dbus".to_owned(),
                rss_kb: 512,
            },
            RunitProcEntry {
                pid: 403,
                ppid: 302,
                comm: "svlogd".to_owned(),
                cmdline: "svlogd -tt /var/log/dbus".to_owned(),
                rss_kb: 384,
            },
            RunitProcEntry {
                pid: 404,
                ppid: 302,
                comm: "dbus-daemon".to_owned(),
                cmdline: "dbus-daemon --system --nofork".to_owned(),
                rss_kb: 8_192,
            },
            // chronyd
            RunitProcEntry {
                pid: 303,
                ppid: 200,
                comm: "runsv".to_owned(),
                cmdline: "runsv chronyd".to_owned(),
                rss_kb: 512,
            },
            RunitProcEntry {
                pid: 405,
                ppid: 303,
                comm: "chronyd".to_owned(),
                cmdline: "chronyd -n -u _chrony".to_owned(),
                rss_kb: 4_096,
            },
            // sshd + logger
            RunitProcEntry {
                pid: 304,
                ppid: 200,
                comm: "runsv".to_owned(),
                cmdline: "runsv sshd".to_owned(),
                rss_kb: 512,
            },
            RunitProcEntry {
                pid: 406,
                ppid: 304,
                comm: "logger".to_owned(),
                cmdline: "logger -t sshd".to_owned(),
                rss_kb: 256,
            },
            RunitProcEntry {
                pid: 407,
                ppid: 304,
                comm: "sshd".to_owned(),
                cmdline: "/usr/bin/sshd -D".to_owned(),
                rss_kb: 6_144,
            },
            // lightdm
            RunitProcEntry {
                pid: 305,
                ppid: 200,
                comm: "runsv".to_owned(),
                cmdline: "runsv lightdm".to_owned(),
                rss_kb: 512,
            },
            RunitProcEntry {
                pid: 408,
                ppid: 305,
                comm: "lightdm".to_owned(),
                cmdline: "/usr/bin/lightdm".to_owned(),
                rss_kb: 16_384,
            },
            // crashed-svc has a runsv supervisor + vlogger only (no daemon child)
            RunitProcEntry {
                pid: 306,
                ppid: 200,
                comm: "runsv".to_owned(),
                cmdline: "runsv crashed-svc".to_owned(),
                rss_kb: 512,
            },
            RunitProcEntry {
                pid: 409,
                ppid: 306,
                comm: "vlogger".to_owned(),
                cmdline: "vlogger -t crashed-svc".to_owned(),
                rss_kb: 256,
            },
        ];

        let resolved = resolve_runit_from_proc(&procs);
        assert_eq!(resolved.get("NetworkManager"), Some(&(402, 24)));
        assert_eq!(resolved.get("dbus"), Some(&(404, 8)));
        assert_eq!(resolved.get("chronyd"), Some(&(405, 4)));
        assert_eq!(resolved.get("sshd"), Some(&(407, 6)));
        assert_eq!(resolved.get("lightdm"), Some(&(408, 16)));
        // Must NOT attribute vlogger PID 409 to crashed-svc
        assert!(!resolved.contains_key("crashed-svc"));

        let installed: Vec<String> = vec![
            "NetworkManager",
            "dbus",
            "chronyd",
            "sshd",
            "lightdm",
            "crashed-svc",
            "bluetoothd",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let enabled: HashSet<String> = vec![
            "NetworkManager",
            "dbus",
            "chronyd",
            "sshd",
            "lightdm",
            "crashed-svc",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let mut script_meta = HashMap::new();
        script_meta.insert(
            "NetworkManager".to_owned(),
            (Some("NetworkManager".to_owned()), vec!["dbus".to_owned()]),
        );
        script_meta.insert(
            "sshd".to_owned(),
            (Some("/usr/bin/sshd".to_owned()), Vec::new()),
        );
        script_meta.insert(
            "lightdm".to_owned(),
            (
                Some("/usr/bin/lightdm".to_owned()),
                vec!["dbus".to_owned(), "NetworkManager".to_owned()],
            ),
        );

        let mut pid_sockets = HashMap::new();
        pid_sockets.insert(407, (2, ServiceExposure::wildcard));

        let (records, deps) = runit_records_from_data(
            &installed,
            &enabled,
            &[],
            &resolved,
            &script_meta,
            &pid_sockets,
            false,
        );
        assert_eq!(records.len(), 7);
        assert_eq!(deps.len(), 3);

        let sshd = records.iter().find(|r| r.id == "sshd").expect("sshd");
        assert_eq!(sshd.status, ServiceStatus::up);
        assert_eq!(sshd.pid, Some(407));
        assert_eq!(sshd.working_set_mb, 6);
        assert_eq!(sshd.listening_ports, 2);
        assert_eq!(sshd.exposure, ServiceExposure::wildcard);
        assert_eq!(sshd.binary_path, "/usr/bin/sshd");
        assert!(sshd.autostart);
        assert!(!sshd.crashed);

        let dbus = records.iter().find(|r| r.id == "dbus").expect("dbus");
        assert_eq!(dbus.status, ServiceStatus::up);
        assert_eq!(dbus.pid, Some(404));
        assert_eq!(dbus.dependents_running, 2);

        let nm = records
            .iter()
            .find(|r| r.id == "NetworkManager")
            .expect("NetworkManager");
        assert_eq!(nm.depends_on_count, 1);
        assert_eq!(nm.dependents_running, 1);

        let crashed = records
            .iter()
            .find(|r| r.id == "crashed-svc")
            .expect("crashed-svc");
        assert_eq!(crashed.status, ServiceStatus::down);
        assert!(crashed.autostart);
        assert!(crashed.crashed);
        assert_eq!(crashed.exit_code, 1);
        assert_eq!(
            crashed.exit_code_meaning,
            "runit enabled service is not running"
        );

        let disabled = records
            .iter()
            .find(|r| r.id == "bluetoothd")
            .expect("bluetoothd");
        assert_eq!(disabled.status, ServiceStatus::down);
        assert_eq!(disabled.start_mode, ServiceStartMode::disabled);
        assert!(!disabled.autostart);
        assert!(!disabled.crashed);
        assert_eq!(disabled.exit_code, 0);
    }

    #[test]
    fn parses_root_runit_sv_status_output_and_plans_all_verbs_with_blast_radius() {
        let sv_out = "\
run: /var/service/sshd: (pid 567) 1420s; run: log: (pid 566) 1420s
run: /var/service/dbus: (pid 310) 1450s
run: /var/service/NetworkManager: (pid 412) 1445s; run: log: (pid 411) 1445s
run: /var/service/vpn-agent: (pid 620) 1400s
down: /var/service/foo: 12s, normally up
finish: /var/service/closing: (pid 890) 1s
warning: /var/service/unreadable: unable to open supervise/ok: access denied
";
        let rows = parse_runit_sv_status_output(sv_out);
        assert_eq!(rows.len(), 6);

        assert_eq!(rows[0].name, "sshd");
        assert_eq!(rows[0].status, ServiceStatus::up);
        assert_eq!(rows[0].pid, Some(567));
        assert_eq!(rows[0].uptime_secs, Some(1420));

        assert_eq!(rows[4].name, "foo");
        assert_eq!(rows[4].status, ServiceStatus::down);
        assert_eq!(rows[4].pid, None);
        assert_eq!(rows[4].uptime_secs, Some(12));
        assert!(rows[4].normally_up);

        assert_eq!(rows[5].name, "closing");
        assert_eq!(rows[5].status, ServiceStatus::stopping);
        assert_eq!(rows[5].pid, Some(890));

        let installed: Vec<String> = vec![
            "sshd",
            "dbus",
            "NetworkManager",
            "vpn-agent",
            "foo",
            "docker",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let enabled: HashSet<String> = vec!["sshd", "dbus", "NetworkManager", "vpn-agent", "foo"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut script_meta = HashMap::new();
        script_meta.insert(
            "NetworkManager".to_owned(),
            (Some("NetworkManager".to_owned()), vec!["dbus".to_owned()]),
        );
        script_meta.insert(
            "vpn-agent".to_owned(),
            (
                Some("/usr/local/bin/vpn-agent".to_owned()),
                vec!["NetworkManager".to_owned()],
            ),
        );

        let (records, deps) = runit_records_from_data(
            &installed,
            &enabled,
            &rows,
            &HashMap::new(),
            &script_meta,
            &HashMap::new(),
            true,
        );

        let foo = records.iter().find(|r| r.id == "foo").expect("foo");
        assert_eq!(foo.status, ServiceStatus::down);
        assert!(foo.crashed);
        assert_eq!(foo.exit_code, 1);

        let dbus = records.iter().find(|r| r.id == "dbus").expect("dbus");
        let docker = records.iter().find(|r| r.id == "docker").expect("docker");

        // Transitive blast radius: stopping dbus impacts NetworkManager AND vpn-agent
        let stop_impact = plan_service_impact("dbus", ServiceVerb::stop, &records, Ok(&deps));
        assert_eq!(
            stop_impact.primary_confirmed(),
            &["NetworkManager", "vpn-agent"]
        );

        let start_plan = build_service_verb_plan(
            InitSystem::Runit,
            foo,
            ServiceVerb::start,
            plan_service_impact("foo", ServiceVerb::start, &records, Ok(&deps)),
        );
        assert_eq!(start_plan.backend, "linux/runit");
        assert_eq!(start_plan.native_action, "sv start foo");
        assert_eq!(start_plan.inspect_native, "sv status foo");
        assert_eq!(start_plan.outcome, ReceiptOutcome::planned_dry_run);

        let stop_plan =
            build_service_verb_plan(InitSystem::Runit, dbus, ServiceVerb::stop, stop_impact);
        assert_eq!(stop_plan.backend, "linux/runit");
        assert_eq!(stop_plan.native_action, "sv stop dbus");
        assert_eq!(stop_plan.inspect_native, "sv status dbus");
        assert_eq!(stop_plan.blast_radius_count, 2);
        assert_eq!(stop_plan.blast_radius, vec!["NetworkManager", "vpn-agent"]);

        let restart_plan = build_service_verb_plan(
            InitSystem::Runit,
            dbus,
            ServiceVerb::restart,
            plan_service_impact("dbus", ServiceVerb::restart, &records, Ok(&deps)),
        );
        assert_eq!(restart_plan.native_action, "sv restart dbus");

        let enable_plan = build_service_verb_plan(
            InitSystem::Runit,
            docker,
            ServiceVerb::enable,
            plan_service_impact("docker", ServiceVerb::enable, &records, Ok(&deps)),
        );
        assert_eq!(
            enable_plan.native_action,
            "ln -s /etc/sv/docker /var/service/docker"
        );

        let disable_plan = build_service_verb_plan(
            InitSystem::Runit,
            dbus,
            ServiceVerb::disable,
            plan_service_impact("dbus", ServiceVerb::disable, &records, Ok(&deps)),
        );
        assert_eq!(disable_plan.native_action, "rm -f /var/service/dbus");
    }

    #[test]
    fn systemd_requires_bindsto_partof_confirmed_vs_wants_potential_cycles_inactive_and_unavailable()
     {
        use s2_spec::CoverageState;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Graph:
        //   db (running, enabled) <- Requires: api (running, enabled)
        //   api (running, enabled) <- BindsTo: worker (running, manual)
        //   db <- PartOf: cache (running, enabled)
        //   db <- Wants: metrics (running, enabled)
        //   db <- Requires: dormant (inactive, enabled -> excluded from stop, INCLUDED in disable!)
        //   cycle: cyc-a (Requires db, cyc-b) <-> cyc-b (Requires cyc-a), and db Wants cyc-b (cycle back to target!)
        let show_output = "\
Id=db.service
Description=Core Database
ActiveState=active
SubState=running
MainPID=100
UnitFileState=enabled
Wants=cyc-b.service

Id=api.service
Description=API Server
ActiveState=active
SubState=running
MainPID=101
UnitFileState=enabled
Requires=db.service
Wants=db.service

Id=worker.service
Description=Background Worker
ActiveState=active
SubState=running
MainPID=102
UnitFileState=disabled
BindsTo=api.service

Id=cache.service
Description=Cache Proxy
ActiveState=active
SubState=running
MainPID=103
UnitFileState=enabled
PartOf=db.service

Id=metrics.service
Description=Metrics Collector
ActiveState=active
SubState=running
MainPID=104
UnitFileState=enabled
Wants=db.service

Id=dormant.service
Description=Dormant Job
ActiveState=inactive
SubState=dead
MainPID=0
UnitFileState=enabled
Requires=db.service

Id=cyc-a.service
Description=Cycle A
ActiveState=active
SubState=running
MainPID=105
UnitFileState=enabled
Requires=db.service cyc-b.service

Id=cyc-b.service
Description=Cycle B
ActiveState=active
SubState=running
MainPID=106
UnitFileState=enabled
Requires=cyc-a.service
";
        let parsed = parse_systemd_show(show_output);
        let (records, deps) = systemd_props_to_records(&parsed, true, &HashMap::new());

        // Verify SYSTEMD_SHOW_PROPS includes BindsTo, PartOf, and Result
        assert!(SYSTEMD_SHOW_PROPS.contains("BindsTo"));
        assert!(SYSTEMD_SHOW_PROPS.contains("PartOf"));
        assert!(SYSTEMD_SHOW_PROPS.contains("Result"));

        // Verify Requires/BindsTo/PartOf -> Required, Wants -> Advisory (and Requires dominates Wants on api->db)
        assert!(deps.iter().any(|d| {
            d.service_id == "api"
                && d.target_id == "db"
                && d.relation == DependencyRelation::Required
        }));
        assert!(deps.iter().any(|d| {
            d.service_id == "worker"
                && d.target_id == "api"
                && d.relation == DependencyRelation::Required
        }));
        assert!(deps.iter().any(|d| {
            d.service_id == "cache"
                && d.target_id == "db"
                && d.relation == DependencyRelation::Required
        }));
        assert!(deps.iter().any(|d| {
            d.service_id == "metrics"
                && d.target_id == "db"
                && d.relation == DependencyRelation::Advisory
        }));

        let db = records.iter().find(|r| r.id == "db").expect("db");

        // 1. Stop: confirmed transitive chain (api, cache, cyc-a, cyc-b, worker), potential (metrics),
        //    dormant excluded because inactive.
        let stop_impact = plan_service_impact("db", ServiceVerb::stop, &records, Ok(&deps));
        assert_eq!(stop_impact.coverage, CoverageState::Available);
        assert_eq!(
            stop_impact.immediate_confirmed,
            vec!["api", "cache", "cyc-a", "cyc-b", "worker"]
        );
        assert_eq!(stop_impact.immediate_potential, vec!["metrics"]);
        assert!(stop_impact.next_boot_confirmed.is_empty());

        let stop_receipt =
            build_service_verb_plan(InitSystem::Systemd, db, ServiceVerb::stop, stop_impact);
        assert_eq!(stop_receipt.blast_radius_count, 5);
        assert_eq!(
            stop_receipt.blast_radius,
            vec!["api", "cache", "cyc-a", "cyc-b", "worker"]
        );
        assert!(stop_receipt.message.contains("immediate confirmed: 5"));
        assert!(
            stop_receipt
                .message
                .contains("immediate potential: 1 [metrics]")
        );

        // 2. Disable: next-boot impact includes autostart `dormant`, excludes disabled `worker`,
        //    and leaves immediate lists empty.
        let disable_impact = plan_service_impact("db", ServiceVerb::disable, &records, Ok(&deps));
        assert_eq!(disable_impact.coverage, CoverageState::Available);
        assert!(disable_impact.immediate_confirmed.is_empty());
        assert_eq!(
            disable_impact.next_boot_confirmed,
            vec!["api", "cache", "cyc-a", "cyc-b", "dormant"]
        );
        assert_eq!(disable_impact.next_boot_potential, vec!["metrics"]);

        let disable_receipt = build_service_verb_plan(
            InitSystem::Systemd,
            db,
            ServiceVerb::disable,
            disable_impact,
        );
        assert_eq!(disable_receipt.blast_radius_count, 5);
        assert_eq!(
            disable_receipt.blast_radius,
            vec!["api", "cache", "cyc-a", "cyc-b", "dormant"]
        );
        assert!(disable_receipt.message.contains("next-boot confirmed: 5"));

        // 3. Denied / failed dependency lookup -> CoverageState::Unavailable (NEVER claim verified 0!)
        let unavailable_impact = plan_service_impact(
            "db",
            ServiceVerb::stop,
            &records,
            Err("systemctl show permission denied".to_owned()),
        );
        assert_eq!(unavailable_impact.coverage, CoverageState::Unavailable);
        let unavail_receipt = build_service_verb_plan(
            InitSystem::Systemd,
            db,
            ServiceVerb::stop,
            unavailable_impact,
        );
        assert_eq!(unavail_receipt.blast_radius_count, 0);
        assert_eq!(
            unavail_receipt.impact.as_ref().unwrap().coverage,
            CoverageState::Unavailable
        );
        assert!(unavail_receipt.message.contains("impact unknown"));

        // 4. Dry-run executes ZERO mutations!
        let calls = AtomicUsize::new(0);
        let dry_receipt = execute_service_verb_with(
            InitSystem::Systemd,
            db,
            ServiceVerb::stop,
            true,
            plan_service_impact("db", ServiceVerb::stop, &records, Ok(&deps)),
            |_init, _id, _verb| {
                calls.fetch_add(1, Ordering::SeqCst);
                panic!("dry-run must never execute a native mutation command");
            },
            |_id| panic!("dry-run must never poll post-mutation status"),
        )
        .expect("dry-run receipt");
        assert!(dry_receipt.dry_run);
        assert_eq!(dry_receipt.outcome, ReceiptOutcome::planned_dry_run);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn openrc_need_confirmed_vs_use_after_potential_on_stop_and_disable() {
        use s2_spec::CoverageState;

        let rc_status = "\
Runlevel: default
 net                                                               [  started  ]
 sshd                                                              [  started  ]
 logger                                                            [  started  ]
 backup                                                            [  stopped  ]
";
        let rows = parse_openrc_status(rc_status);
        let autostart = HashSet::from([
            "net".to_owned(),
            "sshd".to_owned(),
            "logger".to_owned(),
            "backup".to_owned(),
        ]);
        let init_d = vec![
            "net".to_owned(),
            "sshd".to_owned(),
            "logger".to_owned(),
            "backup".to_owned(),
        ];
        let mut deps_map = HashMap::new();
        deps_map.insert(
            "sshd".to_owned(),
            parse_openrc_init_script_deps("depend() {\n need net\n after logger\n}\n"),
        );
        deps_map.insert(
            "logger".to_owned(),
            parse_openrc_init_script_deps("depend() {\n use net\n}\n"),
        );
        deps_map.insert(
            "backup".to_owned(),
            parse_openrc_init_script_deps("depend() {\n need net\n}\n"),
        );

        let (records, deps) = openrc_rows_to_records(&rows, &autostart, &init_d, &deps_map, true);

        let stop_plan = plan_service_impact("net", ServiceVerb::stop, &records, Ok(&deps));
        assert_eq!(stop_plan.coverage, CoverageState::Available);
        assert_eq!(stop_plan.immediate_confirmed, vec!["sshd"]);
        assert_eq!(stop_plan.immediate_potential, vec!["logger"]);

        let disable_plan = plan_service_impact("net", ServiceVerb::disable, &records, Ok(&deps));
        assert_eq!(disable_plan.coverage, CoverageState::Available);
        assert!(disable_plan.immediate_confirmed.is_empty());
        assert_eq!(disable_plan.next_boot_confirmed, vec!["backup", "sshd"]);
        assert_eq!(disable_plan.next_boot_potential, vec!["logger"]);
    }

    #[test]
    fn ubuntu_snapd_success_exit_status_42_with_result_success_is_not_crashed() {
        let show = "\
Id=snapd.service
Description=Snap Daemon
ActiveState=inactive
SubState=dead
MainPID=0
UnitFileState=enabled
ExecMainStatus=42
Result=success
TriggeredBy=snapd.socket
Type=notify

Id=broken.service
Description=Broken Daemon
ActiveState=failed
SubState=failed
MainPID=0
UnitFileState=enabled
ExecMainStatus=42
Result=exit-code
Type=simple
";
        let props = parse_systemd_show(show);
        let (records, _deps) = systemd_props_to_records(&props, false, &HashMap::new());
        let snapd = records.iter().find(|r| r.id == "snapd").expect("snapd");
        assert_eq!(snapd.status, ServiceStatus::down);
        assert_eq!(
            snapd.exit_code, 0,
            "Result=success must clear SuccessExitStatus=42"
        );
        assert!(!snapd.crashed);

        let broken = records.iter().find(|r| r.id == "broken").expect("broken");
        assert_eq!(broken.status, ServiceStatus::down);
        assert_eq!(broken.exit_code, 42);
        assert!(broken.crashed);
    }
}
