use crate::cmd::{CMD_TIMEOUT, PROBE_TIMEOUT, run_cmd_capture};
use crate::sockets::read_sockets;
use s2_engine::S2Error;
use s2_spec::{
    DependencyRelation, ExposureScope, MutationReceipt, RawServiceAtom, ReceiptOutcome,
    ServiceDependency, ServiceExposure, ServiceImpactPlan, ServiceKind, ServiceRecord,
    ServiceRecoveryAction, ServiceStartMode, ServiceStatus, ServiceVerb, SocketState,
    plan_service_impact,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// Known FreeBSD one-shot boot scripts that run to completion during rc(8) startup
/// and do not stay resident as long-running daemons.
pub const ONESHOT_RC_SCRIPTS: &[&str] = &[
    "abi",
    "adjkerntz",
    "archdep",
    "bgfsck",
    "cleanvar",
    "cleartmp",
    "DAEMON",
    "defaultroute",
    "devfs",
    "devmatch",
    "dmesg",
    "dumpon",
    "entropy",
    "FILESYSTEMS",
    "fsck",
    "gptboot",
    "growfs",
    "hostid",
    "hostid_save",
    "ip6addrctl",
    "ipfilter",
    "ipfw",
    "kldxref",
    "ldconfig",
    "LOGIN",
    "mixer",
    "motd",
    "mountcritlocal",
    "mountcritremote",
    "mountlate",
    "netif",
    "NETWORKING",
    "newsyslog",
    "os-release",
    "pf",
    "random",
    "rctl",
    "resolv",
    "root",
    "routing",
    "savecore",
    "securelevel",
    "SERVERS",
    "swap",
    "syscons",
    "sysctl",
    "tmp",
    "utx",
    "var",
    "var_run",
    "virecover",
    "vt",
    "zfs",
    "zfsbe",
    "zfskeys",
    "zpool",
    "zpoolreguid",
    "zpoolupgrade",
    "zvol",
];

/// Metadata parsed directly from an `/etc/rc.d/<name>` or `/usr/local/etc/rc.d/<name>` script.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RcScriptMeta {
    pub name: String,
    pub script_path: String,
    pub provides: Vec<String>,
    pub requires: Vec<String>,
    pub keywords: Vec<String>,
    pub description: String,
    pub command: Option<String>,
    pub has_status_cmd: bool,
}

/// Parsed result of `service <name> onestatus` / `status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RcStatusParse {
    Running(Option<u64>),
    Stopped,
    Unknown,
}

/// Compact process info from `ps -axo pid,ppid,rss,comm` for daemon enrichment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PsBrief {
    pub pid: u64,
    pub ppid: u64,
    pub rss_kb: u64,
    pub comm: String,
}

/// Parses `service -e` output (enabled script full paths) into `(name, path)` pairs.
pub fn parse_service_e_output(output: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let path = raw_line.trim();
        if path.is_empty() || !path.contains('/') {
            continue;
        }
        if let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str())
            && !name.is_empty()
            && seen.insert(name.to_owned())
        {
            out.push((name.to_owned(), path.to_owned()));
        }
    }
    out
}

/// Parses `service -l` output (all installed rc.d script names).
pub fn parse_service_l_output(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let name = raw_line.trim();
        if name.is_empty() || name.contains('/') {
            continue;
        }
        if seen.insert(name.to_owned()) {
            names.push(name.to_owned());
        }
    }
    names
}

fn unquote_sh(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Parses `# PROVIDE:`, `# REQUIRE:`, `# KEYWORD:`, `desc=`, and `command=` headers from an rc.d script.
pub fn parse_rc_script_headers(name: &str, script_path: &str, content: &str) -> RcScriptMeta {
    let mut meta = RcScriptMeta {
        name: name.to_owned(),
        script_path: script_path.to_owned(),
        ..RcScriptMeta::default()
    };
    let mut rc_name = name.to_owned();

    for raw_line in content.lines().take(120) {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("# PROVIDE:") {
            meta.provides
                .extend(rest.split_whitespace().map(str::to_owned));
        } else if let Some(rest) = line.strip_prefix("# REQUIRE:") {
            meta.requires
                .extend(rest.split_whitespace().map(str::to_owned));
        } else if let Some(rest) = line.strip_prefix("# KEYWORD:") {
            meta.keywords
                .extend(rest.split_whitespace().map(str::to_owned));
        } else if line.starts_with('#') || line.is_empty() {
            continue;
        } else if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            // Strip inline comments outside quotes conservatively.
            let val_clean = unquote_sh(v.split(" #").next().unwrap_or(v).trim());
            match key {
                "name" if !val_clean.is_empty() => {
                    rc_name = val_clean;
                }
                "desc" if meta.description.is_empty() && !val_clean.is_empty() => {
                    meta.description = val_clean;
                }
                "command" if meta.command.is_none() && !val_clean.is_empty() => {
                    let expanded = val_clean
                        .replace("${name}", &rc_name)
                        .replace("$name", &rc_name);
                    meta.command = Some(expanded);
                }
                "status_cmd" if !val_clean.is_empty() => {
                    meta.has_status_cmd = true;
                }
                _ => {}
            }
        }
    }

    meta
}

/// Returns `true` when an rc.d script is a one-shot boot/setup task rather than a resident daemon.
pub fn is_oneshot_rc_script(meta: &RcScriptMeta) -> bool {
    if ONESHOT_RC_SCRIPTS
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&meta.name))
    {
        return true;
    }
    if meta
        .keywords
        .iter()
        .any(|k| k.eq_ignore_ascii_case("nostart"))
    {
        return true;
    }
    meta.command.is_none() && !meta.has_status_cmd
}

/// Parses `service <name> status` / `onestatus` stdout/stderr.
///
/// On FreeBSD, base daemons such as `cron`, `syslogd`, and `devd` write `0600 root:wheel`
/// PID files under `/var/run/*.pid`. When an unprivileged caller runs `service <name> onestatus`,
/// `rc.subr` prints `<name> is not running.` alongside `cannot open /var/run/<name>.pid: Permission denied`.
/// Returning `RcStatusParse::Unknown` in that case allows synthesis to fall back cleanly to `ps`.
pub fn parse_service_status_output(output: &str) -> RcStatusParse {
    let mut saw_stopped = false;
    let mut saw_pidfile_denied = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low.contains("is running as pid") {
            if let Some(idx) = low.find("as pid") {
                let after = &line[idx + 6..];
                let pid = after
                    .split_whitespace()
                    .next()
                    .map(|tok| tok.trim_end_matches(['.', ',', ';']))
                    .and_then(|tok| tok.parse::<u64>().ok());
                return RcStatusParse::Running(pid);
            }
            return RcStatusParse::Running(None);
        }
        if low.contains("permission denied")
            || (low.contains("cannot open") && low.contains(".pid"))
        {
            saw_pidfile_denied = true;
            continue;
        }
        if low.contains("is not running") {
            saw_stopped = true;
            continue;
        }
        if low.contains("is running") {
            return RcStatusParse::Running(None);
        }
    }

    if saw_pidfile_denied {
        RcStatusParse::Unknown
    } else if saw_stopped {
        RcStatusParse::Stopped
    } else {
        RcStatusParse::Unknown
    }
}

/// Parses `ps -axo pid,ppid,rss,comm` (or legacy 3-column `pid,rss,comm`) into [`PsBrief`] rows.
pub fn parse_ps_brief(output: &str) -> Vec<PsBrief> {
    let mut lines = output.lines();
    let header = lines.next().unwrap_or_default().to_ascii_uppercase();
    let has_ppid = header.contains("PPID");
    let mut rows = Vec::new();
    for line in lines {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if has_ppid {
            if parts.len() < 4 {
                continue;
            }
            let Ok(pid) = parts[0].parse::<u64>() else {
                continue;
            };
            let ppid = parts[1].parse::<u64>().unwrap_or(0);
            let rss_kb = parts[2].parse::<u64>().unwrap_or(0);
            let comm = parts[3..].join(" ");
            if !comm.is_empty() {
                rows.push(PsBrief {
                    pid,
                    ppid,
                    rss_kb,
                    comm,
                });
            }
        } else {
            if parts.len() < 3 {
                continue;
            }
            let Ok(pid) = parts[0].parse::<u64>() else {
                continue;
            };
            let rss_kb = parts[1].parse::<u64>().unwrap_or(0);
            let comm = parts[2..].join(" ");
            if !comm.is_empty() {
                rows.push(PsBrief {
                    pid,
                    ppid: 0,
                    rss_kb,
                    comm,
                });
            }
        }
    }
    rows
}

/// Builds `ServiceDependency` edges from parsed rc.d `# PROVIDE:` and `# REQUIRE:` headers.
pub fn build_rc_dependencies(scripts: &[RcScriptMeta]) -> Vec<ServiceDependency> {
    let mut provider_map: HashMap<&str, Vec<&str>> = HashMap::new();
    for sc in scripts {
        for p in &sc.provides {
            provider_map
                .entry(p.as_str())
                .or_default()
                .push(sc.name.as_str());
        }
        provider_map
            .entry(sc.name.as_str())
            .or_default()
            .push(sc.name.as_str());
    }
    for list in provider_map.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    let mut deps = Vec::new();
    let mut seq = 0usize;

    for sc in scripts {
        let mut seen_targets: HashSet<&str> = HashSet::new();
        for req in &sc.requires {
            if let Some(providers) = provider_map.get(req.as_str()) {
                for &target in providers {
                    if target != sc.name.as_str() && seen_targets.insert(target) {
                        deps.push(ServiceDependency {
                            id: format!("dep-{seq}"),
                            service_id: sc.name.clone(),
                            target_id: target.to_owned(),
                            relation: DependencyRelation::Required,
                        });
                        seq += 1;
                    }
                }
            }
        }
    }

    deps
}

fn match_ps_for_service<'a>(meta: &RcScriptMeta, ps_rows: &'a [PsBrief]) -> Option<&'a PsBrief> {
    let cmd_base = meta
        .command
        .as_deref()
        .and_then(|c| Path::new(c).file_name().and_then(|n| n.to_str()));
    for row in ps_rows {
        let comm_base = Path::new(&row.comm)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&row.comm);
        if comm_base.eq_ignore_ascii_case(&meta.name) {
            return Some(row);
        }
        if let Some(cb) = cmd_base
            && comm_base.eq_ignore_ascii_case(cb)
        {
            return Some(row);
        }
    }
    None
}

struct ResolvedRcService<'a> {
    meta: &'a RcScriptMeta,
    status: ServiceStatus,
    start_mode: ServiceStartMode,
    pid: Option<u64>,
    exit_code: u32,
    exit_meaning: String,
}

/// Pure synthesis of S² `ServiceRecord`s and `ServiceDependency` edges from parsed rc.d metadata,
/// enabled set, live daemon status map, process list, and socket map.
pub fn synthesize_rc_services(
    scripts: &[RcScriptMeta],
    enabled_names: &HashSet<String>,
    status_overrides: &HashMap<String, RcStatusParse>,
    ps_rows: &[PsBrief],
    pid_sockets: &HashMap<u64, (u32, ServiceExposure)>,
    caller_elevated: bool,
) -> (Vec<ServiceRecord>, Vec<ServiceDependency>) {
    let deps = build_rc_dependencies(scripts);
    let ps_by_pid: HashMap<u64, &PsBrief> = ps_rows.iter().map(|r| (r.pid, r)).collect();

    // First pass: resolve status + pid for every script so we can count `dependents_running`.
    let mut resolved: Vec<ResolvedRcService<'_>> = Vec::with_capacity(scripts.len());
    let mut running_set: HashSet<String> = HashSet::new();

    for sc in scripts {
        let enabled = enabled_names.contains(&sc.name);
        let oneshot = is_oneshot_rc_script(sc);
        let start_mode = if enabled {
            ServiceStartMode::auto
        } else {
            ServiceStartMode::disabled
        };

        let (status, pid, exit_code, exit_meaning) =
            if let Some(st) = status_overrides.get(&sc.name) {
                match *st {
                    RcStatusParse::Running(p) => {
                        let resolved_pid =
                            p.or_else(|| match_ps_for_service(sc, ps_rows).map(|r| r.pid));
                        (ServiceStatus::up, resolved_pid, 0, String::new())
                    }
                    RcStatusParse::Stopped => {
                        if enabled && !oneshot {
                            (
                                ServiceStatus::down,
                                None,
                                1,
                                "rc.d enabled daemon is not running".to_owned(),
                            )
                        } else if enabled && oneshot {
                            (ServiceStatus::up, None, 0, String::new())
                        } else {
                            (ServiceStatus::down, None, 0, String::new())
                        }
                    }
                    RcStatusParse::Unknown => {
                        if let Some(p) = match_ps_for_service(sc, ps_rows) {
                            (ServiceStatus::up, Some(p.pid), 0, String::new())
                        } else if enabled && oneshot {
                            (ServiceStatus::up, None, 0, String::new())
                        } else {
                            (ServiceStatus::down, None, 0, String::new())
                        }
                    }
                }
            } else if enabled && oneshot {
                // Completed boot one-shot script: never falsely flag as crashed.
                (ServiceStatus::up, None, 0, String::new())
            } else if !oneshot && let Some(p) = match_ps_for_service(sc, ps_rows) {
                (ServiceStatus::up, Some(p.pid), 0, String::new())
            } else {
                (ServiceStatus::down, None, 0, String::new())
            };

        if status == ServiceStatus::up {
            running_set.insert(sc.name.clone());
        }
        resolved.push(ResolvedRcService {
            meta: sc,
            status,
            start_mode,
            pid,
            exit_code,
            exit_meaning,
        });
    }

    let mut depends_on_counts: HashMap<&str, u32> = HashMap::new();
    let mut dependents_running: HashMap<&str, u32> = HashMap::new();
    for d in &deps {
        *depends_on_counts.entry(d.service_id.as_str()).or_insert(0) += 1;
        if running_set.contains(&d.service_id) {
            *dependents_running.entry(d.target_id.as_str()).or_insert(0) += 1;
        }
    }

    let mut children_by_ppid: HashMap<u64, Vec<&PsBrief>> = HashMap::new();
    for row in ps_rows {
        if row.ppid > 1 {
            children_by_ppid.entry(row.ppid).or_default().push(row);
        }
    }
    let exposure_rank = |e: ServiceExposure| match e {
        ServiceExposure::none => 0,
        ServiceExposure::loopback => 1,
        ServiceExposure::lan => 2,
        ServiceExposure::wildcard => 3,
        ServiceExposure::public => 4,
    };

    let mut records = Vec::with_capacity(resolved.len());
    for item in resolved {
        let sc = item.meta;
        let status = item.status;
        let start_mode = item.start_mode;
        let pid = item.pid;
        let exit_code = item.exit_code;
        let exit_meaning = item.exit_meaning;
        // FreeBSD ports commonly supervise services via `/usr/sbin/daemon` (`daemon(8)`),
        // where the pidfile points to the tiny supervisor PID and the direct child holds
        // the real memory footprint and listening sockets.
        let is_daemon_supervisor = pid
            .and_then(|p| ps_by_pid.get(&p))
            .is_some_and(|r| r.comm.eq_ignore_ascii_case("daemon"));
        let working_set_mb = match pid {
            Some(p) => {
                let mut total_kb = ps_by_pid.get(&p).map_or(0, |r| r.rss_kb);
                if is_daemon_supervisor && let Some(kids) = children_by_ppid.get(&p) {
                    for kid in kids {
                        total_kb = total_kb.saturating_add(kid.rss_kb);
                    }
                }
                total_kb / 1024
            }
            None => 0,
        };
        let (listening_ports, exposure) = match pid {
            Some(p) => {
                let (mut ports, mut exp) = pid_sockets
                    .get(&p)
                    .copied()
                    .unwrap_or((0, ServiceExposure::none));
                if let Some(kids) = children_by_ppid.get(&p) {
                    for kid in kids {
                        if let Some(&(kp, ke)) = pid_sockets.get(&kid.pid) {
                            ports = ports.saturating_add(kp);
                            if exposure_rank(ke) > exposure_rank(exp) {
                                exp = ke;
                            }
                        }
                    }
                }
                (ports, exp)
            }
            None => (0, ServiceExposure::none),
        };
        let binary_path = sc.command.clone().unwrap_or_else(|| sc.script_path.clone());
        let display_name = if sc.description.is_empty() {
            sc.name.clone()
        } else {
            sc.description.clone()
        };

        records.push(ServiceRecord::from_atom(RawServiceAtom {
            id: sc.name.clone(),
            display_name,
            description: sc.description.clone(),
            status,
            start_mode,
            service_kind: ServiceKind::own_process,
            pid,
            can_stop: status == ServiceStatus::up && !is_oneshot_rc_script(sc),
            exit_code,
            exit_code_meaning: exit_meaning,
            trigger_started: false,
            recovery_action: ServiceRecoveryAction::none,
            depends_on_count: depends_on_counts
                .get(sc.name.as_str())
                .copied()
                .unwrap_or(0),
            dependents_running: dependents_running
                .get(sc.name.as_str())
                .copied()
                .unwrap_or(0),
            working_set_mb,
            listening_ports,
            exposure,
            binary_path,
            account: "root".to_owned(),
            caller_elevated,
        }));
    }

    records.sort_by(|a, b| a.id.cmp(&b.id));
    (records, deps)
}

fn build_pid_socket_map() -> HashMap<u64, (u32, ServiceExposure)> {
    let mut map: HashMap<u64, (u32, ServiceExposure)> = HashMap::new();
    let Ok(sockets) = read_sockets() else {
        return map;
    };
    for sock in sockets {
        if !matches!(sock.state, SocketState::listen | SocketState::bound) {
            continue;
        }
        let Some(pid) = sock.pid else {
            continue;
        };
        let entry = map.entry(pid).or_insert((0, ServiceExposure::none));
        entry.0 = entry.0.saturating_add(1);
        let rank = |e: ServiceExposure| match e {
            ServiceExposure::none => 0,
            ServiceExposure::loopback => 1,
            ServiceExposure::lan => 2,
            ServiceExposure::wildcard => 3,
            ServiceExposure::public => 4,
        };
        let next = match sock.exposure {
            ExposureScope::loopback => ServiceExposure::loopback,
            ExposureScope::lan => ServiceExposure::lan,
            ExposureScope::wildcard => ServiceExposure::wildcard,
            ExposureScope::public => ServiceExposure::public,
        };
        if rank(next) > rank(entry.1) {
            entry.1 = next;
        }
    }
    map
}

fn query_ps_brief() -> Vec<PsBrief> {
    run_cmd_capture("ps", &["-axo", "pid,ppid,rss,comm"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success || !o.stdout.is_empty())
        .map(|o| parse_ps_brief(&o.stdout_string()))
        .unwrap_or_default()
}

fn find_rc_script_path(name: &str, enabled_paths: &HashMap<String, String>) -> String {
    if let Some(p) = enabled_paths.get(name) {
        return p.clone();
    }
    let local_candidate = format!("/usr/local/etc/rc.d/{name}");
    if Path::new(&local_candidate).is_file() {
        return local_candidate;
    }
    let base_candidate = format!("/etc/rc.d/{name}");
    if Path::new(&base_candidate).is_file() {
        return base_candidate;
    }
    base_candidate
}

fn load_rc_scripts_from_host() -> Result<(Vec<RcScriptMeta>, HashSet<String>), S2Error> {
    let e_out = run_cmd_capture("service", &["-e"], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `service -e`: {e}")))?;
    let enabled_pairs = if e_out.success || !e_out.stdout.is_empty() {
        parse_service_e_output(&e_out.stdout_string())
    } else {
        Vec::new()
    };

    let mut enabled_names: HashSet<String> = HashSet::new();
    let mut enabled_paths: HashMap<String, String> = HashMap::new();
    for (name, path) in enabled_pairs {
        enabled_names.insert(name.clone());
        enabled_paths.insert(name, path);
    }

    let l_out = run_cmd_capture("service", &["-l"], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `service -l`: {e}")))?;
    let mut all_names: BTreeMap<String, String> = BTreeMap::new();
    for name in parse_service_l_output(&l_out.stdout_string()) {
        let path = find_rc_script_path(&name, &enabled_paths);
        all_names.insert(name, path);
    }
    for (name, path) in &enabled_paths {
        all_names
            .entry(name.clone())
            .or_insert_with(|| path.clone());
    }

    let mut scripts = Vec::with_capacity(all_names.len());
    for (name, path) in all_names {
        let content = fs::read_to_string(&path).unwrap_or_default();
        scripts.push(parse_rc_script_headers(&name, &path, &content));
    }

    Ok((scripts, enabled_names))
}

fn query_single_rc_status(name: &str) -> RcStatusParse {
    if let Ok(out) = run_cmd_capture("service", &[name, "onestatus"], PROBE_TIMEOUT) {
        let combined = format!("{}\n{}", out.stdout_string(), out.stderr_string());
        let parsed = parse_service_status_output(&combined);
        if parsed != RcStatusParse::Unknown {
            return parsed;
        }
    }
    if let Ok(out) = run_cmd_capture("service", &[name, "status"], PROBE_TIMEOUT) {
        let combined = format!("{}\n{}", out.stdout_string(), out.stderr_string());
        return parse_service_status_output(&combined);
    }
    RcStatusParse::Unknown
}

/// Reads live FreeBSD `rc.d` services.
///
/// Spawns `service <name> onestatus` **only** for enabled resident daemons (or for an explicit
/// `point_key` lookup), avoiding spawning ~180 subprocesses for disabled or one-shot scripts.
pub fn read_services(
    point_key: Option<&str>,
    caller_elevated: bool,
) -> Result<Vec<ServiceRecord>, S2Error> {
    let (scripts, enabled_names) = load_rc_scripts_from_host()?;
    let ps_rows = query_ps_brief();
    let pid_sockets = build_pid_socket_map();

    let mut status_overrides: HashMap<String, RcStatusParse> = HashMap::new();
    if let Some(key) = point_key {
        let Some(target) = scripts
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(key))
            .cloned()
        else {
            return Ok(Vec::new());
        };
        if !is_oneshot_rc_script(&target) {
            status_overrides.insert(target.name.clone(), query_single_rc_status(&target.name));
        }
        let (all_records, _) = synthesize_rc_services(
            &scripts,
            &enabled_names,
            &status_overrides,
            &ps_rows,
            &pid_sockets,
            caller_elevated,
        );
        return Ok(all_records
            .into_iter()
            .filter(|r| r.id.eq_ignore_ascii_case(&target.name))
            .collect());
    }

    // Full scan: only query status for enabled non-oneshot daemons.
    for sc in &scripts {
        if enabled_names.contains(&sc.name) && !is_oneshot_rc_script(sc) {
            status_overrides.insert(sc.name.clone(), query_single_rc_status(&sc.name));
        }
    }

    let (records, _) = synthesize_rc_services(
        &scripts,
        &enabled_names,
        &status_overrides,
        &ps_rows,
        &pid_sockets,
        caller_elevated,
    );
    Ok(records)
}

/// Reads `# PROVIDE:` / `# REQUIRE:` dependency edges directly from FreeBSD rc.d scripts.
pub fn read_service_dependencies() -> Result<Vec<ServiceDependency>, S2Error> {
    let (scripts, _) = load_rc_scripts_from_host()?;
    Ok(build_rc_dependencies(&scripts))
}

fn native_action_for_verb(id: &str, verb: ServiceVerb) -> String {
    match verb {
        ServiceVerb::start => format!("service {id} start"),
        ServiceVerb::stop => format!("service {id} stop"),
        ServiceVerb::restart => format!("service {id} restart"),
        ServiceVerb::enable => format!("sysrc {id}_enable=YES"),
        ServiceVerb::disable => format!("sysrc {id}_enable=NO"),
    }
}

/// Builds a deterministic dry-run [`MutationReceipt`] for a FreeBSD `rc.d` lifecycle verb.
pub fn build_service_verb_plan(
    svc: &ServiceRecord,
    verb: ServiceVerb,
    impact: ServiceImpactPlan,
) -> MutationReceipt {
    let pre_status = match verb {
        ServiceVerb::enable | ServiceVerb::disable => format!("{:?}", svc.start_mode),
        ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
            format!("{:?}", svc.status)
        }
    };
    let expected_status = verb.expected_post_state_label().to_owned();
    let native_action = native_action_for_verb(&svc.id, verb);
    let inspect_native = format!("service {} status", svc.id);
    let blast_radius: Vec<String> = impact.primary_confirmed().to_vec();
    let blast_count = blast_radius.len();

    let message = match impact.summary_clause() {
        Some(clause) => {
            format!("Dry-run plan: `{native_action}` ({pre_status} -> {expected_status}); {clause}")
        }
        None => format!("Dry-run plan: `{native_action}` ({pre_status} -> {expected_status})"),
    };

    MutationReceipt {
        domain: "services".to_owned(),
        entity_id: svc.id.clone(),
        verb: verb.as_str().to_owned(),
        dry_run: true,
        outcome: ReceiptOutcome::planned_dry_run,
        converged: false,
        backend: "freebsd/rc.d".to_owned(),
        elevation_required: svc.elevation_required,
        pre_status: pre_status.clone(),
        post_status: pre_status,
        expected_status,
        elapsed_ms: 0,
        blast_radius_count: blast_count,
        blast_radius,
        impact: Some(impact),
        horizontal_routes: Vec::new(),
        message,
        native_action,
        inspect_native,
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

/// Plans (`dry_run = true`) or executes a lifecycle verb against FreeBSD `rc.d` / `sysrc`.
pub fn execute_service_verb(
    id: &str,
    verb: ServiceVerb,
    dry_run: bool,
    caller_elevated: bool,
) -> Result<MutationReceipt, S2Error> {
    let svcs = read_services(Some(id), caller_elevated)?;
    let Some(svc) = svcs.first() else {
        return Err(S2Error::NotFound {
            domain: "services".to_owned(),
            id: id.to_owned(),
        });
    };

    let impact = if matches!(
        verb,
        ServiceVerb::stop | ServiceVerb::restart | ServiceVerb::disable
    ) {
        match (
            read_services(None, caller_elevated),
            read_service_dependencies(),
        ) {
            (Ok(all), Ok(deps)) => plan_service_impact(&svc.id, verb, &all, Ok(&deps)),
            (Err(err), _) => plan_service_impact(
                &svc.id,
                verb,
                &[],
                Err(format!("failed to enumerate FreeBSD rc.d services: {err}")),
            ),
            (Ok(all), Err(err)) => plan_service_impact(
                &svc.id,
                verb,
                &all,
                Err(format!(
                    "failed to enumerate FreeBSD rc.d dependencies: {err}"
                )),
            ),
        }
    } else {
        plan_service_impact(&svc.id, verb, &[], Ok(&[]))
    };

    let plan = build_service_verb_plan(svc, verb, impact);
    if dry_run {
        return Ok(plan);
    }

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
                "Elevation required: run as root or via sudo/doas to execute `{}`",
                plan.native_action
            ),
            ..plan
        });
    }

    let started = Instant::now();
    let sysrc_arg;
    let (program, args): (&str, Vec<&str>) = match verb {
        ServiceVerb::start | ServiceVerb::stop | ServiceVerb::restart => {
            ("service", vec![svc.id.as_str(), verb.as_str()])
        }
        ServiceVerb::enable => {
            sysrc_arg = format!("{}_enable=YES", svc.id);
            ("sysrc", vec![sysrc_arg.as_str()])
        }
        ServiceVerb::disable => {
            sysrc_arg = format!("{}_enable=NO", svc.id);
            ("sysrc", vec![sysrc_arg.as_str()])
        }
    };

    let out = match run_cmd_capture(program, &args, CMD_TIMEOUT) {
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

    if !out.success {
        return Ok(MutationReceipt {
            dry_run: false,
            outcome: ReceiptOutcome::failed,
            converged: false,
            elapsed_ms: started.elapsed().as_millis() as u64,
            message: format!(
                "`{}` exited with {:?}: {}",
                plan.native_action,
                out.exit_code,
                out.stderr_string().trim()
            ),
            ..plan
        });
    }

    // Poll briefly up to 3s for post-condition convergence.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut post_status = plan.post_status.clone();
    let mut converged = false;

    loop {
        if let Ok(after_list) = read_services(Some(&svc.id), caller_elevated)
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
            "Executed `{}` but `{}` did not converge to `{}` within 3000 ms (observed `{}`)",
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

    const RC_DBUS: &str = "\
#!/bin/sh
# PROVIDE: dbus
# REQUIRE: DAEMON ldconfig
# KEYWORD: shutdown
name=\"dbus\"
desc=\"D-Bus message bus daemon\"
command=\"/usr/local/bin/dbus-daemon\"
";

    const RC_LIGHTDM: &str = "\
#!/bin/sh
# PROVIDE: lightdm
# REQUIRE: dbus LOGIN
# KEYWORD: shutdown
name=\"lightdm\"
desc=\"LightDM Display Manager\"
command=\"/usr/local/sbin/lightdm\"
";

    const RC_SSHD: &str = "\
#!/bin/sh
# PROVIDE: sshd
# REQUIRE: LOGIN cleanvar
# KEYWORD: shutdown
name=\"sshd\"
desc=\"Secure Shell Daemon\"
command=\"/usr/sbin/${name}\"
";

    const RC_HOSTID: &str = "\
#!/bin/sh
# PROVIDE: hostid
# REQUIRE: FILESYSTEMS
# KEYWORD: nojail
name=\"hostid\"
desc=\"Set host UUID\"
";

    const RC_KOI: &str = "\
#!/bin/sh
# PROVIDE: koi
# REQUIRE: dbus NETWORKING
name=\"koi\"
desc=\"Koi local mesh daemon\"
command=\"/usr/local/bin/koi\"
";

    #[test]
    fn parses_rc_headers_status_and_computes_transitive_blast_radius() {
        let enabled = parse_service_e_output(
            "/etc/rc.d/hostid\n/etc/rc.d/sshd\n/usr/local/etc/rc.d/dbus\n/usr/local/etc/rc.d/lightdm\n/usr/local/etc/rc.d/koi\n",
        );
        assert_eq!(enabled.len(), 5);
        let enabled_set: HashSet<String> = enabled.into_iter().map(|(n, _)| n).collect();

        let scripts = vec![
            parse_rc_script_headers("dbus", "/usr/local/etc/rc.d/dbus", RC_DBUS),
            parse_rc_script_headers("lightdm", "/usr/local/etc/rc.d/lightdm", RC_LIGHTDM),
            parse_rc_script_headers("sshd", "/etc/rc.d/sshd", RC_SSHD),
            parse_rc_script_headers("hostid", "/etc/rc.d/hostid", RC_HOSTID),
            parse_rc_script_headers("koi", "/usr/local/etc/rc.d/koi", RC_KOI),
        ];

        assert!(is_oneshot_rc_script(&scripts[3]), "hostid must be oneshot");
        assert!(!is_oneshot_rc_script(&scripts[2]), "sshd must be a daemon");
        assert_eq!(scripts[2].command.as_deref(), Some("/usr/sbin/sshd"));

        assert_eq!(
            parse_service_status_output("sshd is running as pid 2753.\n"),
            RcStatusParse::Running(Some(2753))
        );
        assert_eq!(
            parse_service_status_output("lightdm is not running.\n"),
            RcStatusParse::Stopped
        );

        let mut status_overrides = HashMap::new();
        status_overrides.insert("dbus".to_owned(), RcStatusParse::Running(Some(1200)));
        status_overrides.insert("lightdm".to_owned(), RcStatusParse::Running(Some(1400)));
        status_overrides.insert("sshd".to_owned(), RcStatusParse::Running(Some(2753)));
        status_overrides.insert("koi".to_owned(), RcStatusParse::Running(Some(18729)));

        let ps_rows = parse_ps_brief(
            "  PID    RSS COMMAND\n 1200  16384 dbus-daemon\n 1400  32768 lightdm\n 2753  10240 sshd\n18729 262144 koi\n",
        );
        let mut pid_sockets = HashMap::new();
        pid_sockets.insert(2753, (2, ServiceExposure::wildcard));
        pid_sockets.insert(18729, (1, ServiceExposure::loopback));

        let (records, deps) = synthesize_rc_services(
            &scripts,
            &enabled_set,
            &status_overrides,
            &ps_rows,
            &pid_sockets,
            false,
        );

        // Completed boot oneshot `hostid` is marked `up` with `crashed == false`.
        let hostid = records.iter().find(|r| r.id == "hostid").expect("hostid");
        assert_eq!(hostid.status, ServiceStatus::up);
        assert!(!hostid.crashed);

        // `sshd` carries PID, memory, socket exposure, and elevation requirement.
        let sshd = records.iter().find(|r| r.id == "sshd").expect("sshd");
        assert_eq!(sshd.status, ServiceStatus::up);
        assert_eq!(sshd.pid, Some(2753));
        assert_eq!(sshd.working_set_mb, 10);
        assert_eq!(sshd.listening_ports, 2);
        assert_eq!(sshd.exposure, ServiceExposure::wildcard);
        assert!(sshd.elevation_required);

        // Transitive blast radius for stopping `dbus` includes both `koi` and `lightdm`.
        assert!(
            deps.iter()
                .all(|d| d.relation == DependencyRelation::Required)
        );
        let stop_impact = plan_service_impact("dbus", ServiceVerb::stop, &records, Ok(&deps));
        assert_eq!(
            stop_impact.primary_confirmed(),
            &["koi".to_owned(), "lightdm".to_owned()]
        );

        let dbus = records.iter().find(|r| r.id == "dbus").expect("dbus");
        let plan = build_service_verb_plan(dbus, ServiceVerb::stop, stop_impact);
        assert!(plan.dry_run);
        assert_eq!(plan.outcome, ReceiptOutcome::planned_dry_run);
        assert_eq!(plan.backend, "freebsd/rc.d");
        assert_eq!(plan.native_action, "service dbus stop");
        assert_eq!(plan.inspect_native, "service dbus status");
        assert_eq!(plan.blast_radius_count, 2);
        assert_eq!(plan.blast_radius, vec!["koi", "lightdm"]);
        assert!(plan.impact.is_some());

        let enable_plan = build_service_verb_plan(
            sshd,
            ServiceVerb::enable,
            plan_service_impact("sshd", ServiceVerb::enable, &records, Ok(&deps)),
        );
        assert_eq!(enable_plan.native_action, "sysrc sshd_enable=YES");
        let disable_plan = build_service_verb_plan(
            sshd,
            ServiceVerb::disable,
            plan_service_impact("sshd", ServiceVerb::disable, &records, Ok(&deps)),
        );
        assert_eq!(disable_plan.native_action, "sysrc sshd_enable=NO");
    }

    #[test]
    fn flags_enabled_stopped_daemon_as_crashed_but_not_disabled_service() {
        let scripts = vec![
            parse_rc_script_headers("sshd", "/etc/rc.d/sshd", RC_SSHD),
            parse_rc_script_headers("lightdm", "/usr/local/etc/rc.d/lightdm", RC_LIGHTDM),
        ];
        let enabled: HashSet<String> = HashSet::from(["sshd".to_owned()]);
        let mut status = HashMap::new();
        status.insert("sshd".to_owned(), RcStatusParse::Stopped);
        status.insert("lightdm".to_owned(), RcStatusParse::Stopped);

        let (records, _) =
            synthesize_rc_services(&scripts, &enabled, &status, &[], &HashMap::new(), true);
        let sshd = records.iter().find(|r| r.id == "sshd").unwrap();
        assert!(sshd.autostart);
        assert!(sshd.crashed);
        assert_eq!(sshd.exit_code, 1);
        assert!(!sshd.elevation_required);

        let lightdm = records.iter().find(|r| r.id == "lightdm").unwrap();
        assert!(!lightdm.autostart);
        assert!(!lightdm.crashed);
        assert_eq!(lightdm.exit_code, 0);
    }

    #[test]
    fn handles_0600_pidfile_permission_denied_dummy_milestones_and_daemon8_supervisor() {
        let cron_out =
            "cron is not running.\neval: cannot open /var/run/cron.pid: Permission denied\n";
        assert_eq!(
            parse_service_status_output(cron_out),
            RcStatusParse::Unknown
        );

        let rc_cron = "\
#!/bin/sh
# PROVIDE: cron
# REQUIRE: LOGIN
name=\"cron\"
desc=\"Daemon to execute scheduled commands\"
command=\"/usr/sbin/${name}\"
";
        let rc_daemon_barrier = "\
#!/bin/sh
# PROVIDE: DAEMON
# REQUIRE: NETWORKING SERVERS
# This is a dummy dependency
";
        let scripts = vec![
            parse_rc_script_headers("cron", "/etc/rc.d/cron", rc_cron),
            parse_rc_script_headers("DAEMON", "/etc/rc.d/DAEMON", rc_daemon_barrier),
            parse_rc_script_headers("koi", "/usr/local/etc/rc.d/koi", RC_KOI),
        ];
        let enabled: HashSet<String> = HashSet::from(["cron".to_owned(), "koi".to_owned()]);
        let mut status = HashMap::new();
        status.insert("cron".to_owned(), parse_service_status_output(cron_out));
        status.insert("koi".to_owned(), RcStatusParse::Running(Some(18728)));

        let ps_rows = parse_ps_brief(
            "  PID  PPID    RSS COMMAND\n 2762     1   3072 cron\n18728     1   2048 daemon\n18729 18728  24576 koi\n",
        );
        let mut pid_sockets = HashMap::new();
        pid_sockets.insert(18729, (4, ServiceExposure::wildcard));

        let (records, _) =
            synthesize_rc_services(&scripts, &enabled, &status, &ps_rows, &pid_sockets, false);

        // `cron` recovers via `ps` fallback despite 0600 `/var/run/cron.pid`.
        let cron = records.iter().find(|r| r.id == "cron").unwrap();
        assert_eq!(cron.status, ServiceStatus::up);
        assert!(!cron.crashed);
        assert_eq!(cron.pid, Some(2762));
        assert_eq!(cron.working_set_mb, 3);

        // Dummy barrier `DAEMON` must NEVER steal PID 18728 (`daemon(8)`).
        let barrier = records.iter().find(|r| r.id == "DAEMON").unwrap();
        assert_eq!(barrier.status, ServiceStatus::down);
        assert_eq!(barrier.pid, None);

        // `koi` supervised by `daemon(8)` inherits child PID 18729's RAM and listening sockets.
        let koi = records.iter().find(|r| r.id == "koi").unwrap();
        assert_eq!(koi.status, ServiceStatus::up);
        assert_eq!(koi.pid, Some(18728));
        assert_eq!(koi.working_set_mb, 26);
        assert_eq!(koi.listening_ports, 4);
        assert_eq!(koi.exposure, ServiceExposure::wildcard);
    }

    #[test]
    fn rc_impact_plan_covers_chain_diamond_cycle_inactive_stop_vs_disable_and_unavailable() {
        use s2_spec::CoverageState;

        let rc = |name: &str, reqs: &str| {
            let content = format!(
                "#!/bin/sh\n# PROVIDE: {name}\n# REQUIRE: {reqs}\nname=\"{name}\"\ncommand=\"/usr/local/bin/{name}\"\n"
            );
            parse_rc_script_headers(name, &format!("/usr/local/etc/rc.d/{name}"), &content)
        };

        // Graph:
        //   Chain:   app -> mid -> core
        //   Diamond: top -> left -> core, top -> right -> core
        //   Cycle:   cyc_a -> cyc_b -> cyc_a -> core (plus core -> cyc_b cycle back to target)
        //   Inactive: dormant -> core (stopped, enabled -> excluded from stop, included in disable)
        let scripts = vec![
            rc("core", "cyc_b"),
            rc("mid", "core"),
            rc("app", "mid"),
            rc("left", "core"),
            rc("right", "core"),
            rc("top", "left right"),
            rc("cyc_a", "core cyc_b"),
            rc("cyc_b", "cyc_a"),
            rc("dormant", "core"),
        ];
        // app is running manually (NOT enabled), dormant is enabled but stopped!
        let enabled: HashSet<String> = [
            "core", "mid", "left", "right", "top", "cyc_a", "cyc_b", "dormant",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let mut status = HashMap::new();
        for up in [
            "core", "mid", "app", "left", "right", "top", "cyc_a", "cyc_b",
        ] {
            status.insert(up.to_owned(), RcStatusParse::Running(Some(100)));
        }
        status.insert("dormant".to_owned(), RcStatusParse::Stopped);

        let (records, deps) =
            synthesize_rc_services(&scripts, &enabled, &status, &[], &HashMap::new(), true);
        let core = records.iter().find(|r| r.id == "core").expect("core");

        // 1. Stop: chain + diamond (deduped) + cycle (terminates) + dormant excluded!
        let stop_impact = plan_service_impact("core", ServiceVerb::stop, &records, Ok(&deps));
        assert_eq!(stop_impact.coverage, CoverageState::Available);
        assert_eq!(
            stop_impact.immediate_confirmed,
            vec!["app", "cyc_a", "cyc_b", "left", "mid", "right", "top"]
        );
        assert!(stop_impact.next_boot_confirmed.is_empty());

        let stop_receipt = build_service_verb_plan(core, ServiceVerb::stop, stop_impact);
        assert_eq!(stop_receipt.blast_radius_count, 7);
        assert_eq!(
            stop_receipt.blast_radius,
            vec!["app", "cyc_a", "cyc_b", "left", "mid", "right", "top"]
        );

        // 2. Disable: dormant included in next-boot, manual `app` excluded, immediate empty!
        let dis_impact = plan_service_impact("core", ServiceVerb::disable, &records, Ok(&deps));
        assert_eq!(dis_impact.coverage, CoverageState::Available);
        assert!(dis_impact.immediate_confirmed.is_empty());
        assert_eq!(
            dis_impact.next_boot_confirmed,
            vec!["cyc_a", "cyc_b", "dormant", "left", "mid", "right", "top"]
        );
        let dis_receipt = build_service_verb_plan(core, ServiceVerb::disable, dis_impact);
        assert_eq!(dis_receipt.blast_radius_count, 7);
        assert!(dis_receipt.blast_radius.contains(&"dormant".to_owned()));
        assert!(!dis_receipt.blast_radius.contains(&"app".to_owned()));

        // 3. Failed dependency lookup -> CoverageState::Unavailable (never verified 0!)
        let failed_impact = plan_service_impact(
            "core",
            ServiceVerb::stop,
            &records,
            Err("failed to execute `service -l`: permission denied".to_owned()),
        );
        assert_eq!(failed_impact.coverage, CoverageState::Unavailable);
        let failed_receipt = build_service_verb_plan(core, ServiceVerb::stop, failed_impact);
        assert_eq!(failed_receipt.blast_radius_count, 0);
        assert_eq!(
            failed_receipt.impact.as_ref().unwrap().coverage,
            CoverageState::Unavailable
        );
        assert!(failed_receipt.message.contains("impact unknown"));
    }
}
