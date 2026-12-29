//! Read the system Shepherd only. The default socket can belong to a user.
use super::*;
use crate::command::{CMD_TIMEOUT, run_prepared_capture_bounded};

pub(crate) const HERD: &str = "/run/current-system/profile/bin/herd";
pub(crate) const SOCKET: &str = "/var/run/shepherd/socket";

fn command(action: &str) -> Command {
    let mut cmd = Command::new(HERD);
    cmd.args(["-n", "0", "-s", SOCKET, "--", action])
        .env("LC_ALL", "C")
        .env_remove("LANGUAGE");
    cmd
}

fn target(id: &str) -> bool {
    // Shepherd's root service controls the system itself. Also keep receipt
    // commands safe to copy, even for a provision with an unusual name.
    !matches!(id, "" | "root" | "shepherd" | "all")
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-./@:+".contains(&c))
}

pub(super) fn supported(row: &ServiceRecord, verb: ServiceVerb) -> bool {
    target(&row.id)
        && !(row.pid == Some(u64::from(std::process::id()))
            && matches!(verb, ServiceVerb::stop | ServiceVerb::restart))
}

pub(super) fn plan(id: &str, verb: ServiceVerb) -> (String, String, &'static str) {
    if !target(id) {
        return (String::new(), String::new(), "linux/shepherd");
    }
    let render = |action: &str| format!("{HERD} -n 0 -s {SOCKET} -- {action} {id}");
    (render(verb.as_str()), render("status"), "linux/shepherd")
}

pub(super) fn dispatch(row: &ServiceRecord, verb: ServiceVerb) -> ServiceDispatch {
    if !supported(row, verb) || row.elevation_required {
        return Err(ServiceFailure::Dispatch(
            "Shepherd service action unavailable".into(),
        ));
    }
    let mut cmd = command(verb.as_str());
    cmd.arg(&row.id);
    let out = run_prepared_capture_bounded(cmd, "herd", std::time::Duration::from_secs(30), 65536)
        .map_err(|e| {
            if e.contains("timed out") {
                ServiceFailure::Timeout(e)
            } else {
                ServiceFailure::Dispatch(e)
            }
        })?;
    if !out.success {
        return Err(ServiceFailure::Dispatch(format!(
            "Shepherd {} failed for {}",
            verb.as_str(),
            row.id
        )));
    }
    Ok(ServiceObservation::Poll)
}

pub(crate) fn matches_readback(
    before: &ServiceRecord,
    after: &ServiceRecord,
    verb: ServiceVerb,
) -> bool {
    if verb == ServiceVerb::restart
        && before.pid.is_some()
        && (after.pid.is_none() || before.pid == after.pid)
    {
        return false;
    }
    // /proc/PID/exe exists only while the service owns a process.
    before.binary_path == after.binary_path
        || match verb {
            ServiceVerb::start | ServiceVerb::restart => {
                before.pid.is_none() && before.binary_path.is_empty()
            }
            ServiceVerb::stop => after.pid.is_none() && after.binary_path.is_empty(),
            _ => false,
        }
}

/// Look up the canonical provision via the system socket, never a user socket
/// or an alias. Avoid the socket/process enrichment used for inventory.
pub(crate) fn daemon_pid() -> Option<u32> {
    let mut cmd = command("status");
    cmd.arg("s2");
    let out = run_prepared_capture_bounded(cmd, "herd", CMD_TIMEOUT, 65536).ok()?;
    if !out.success {
        return None;
    }
    let text = std::str::from_utf8(&out.stdout).ok()?;
    let (rows, _) = parse(text, None, true).ok()?;
    let [row] = rows.as_slice() else { return None };
    if row.id != "s2"
        || row.status != ServiceStatus::up
        || row.start_mode == ServiceStartMode::disabled
    {
        return None;
    }
    row.pid?.try_into().ok()
}

pub(super) fn query(key: Option<&str>, elevated: bool) -> Result<ServicesAndDeps, S2Error> {
    let cmd = command("detailed-status");
    let output = run_prepared_capture_bounded(cmd, "herd", CMD_TIMEOUT, 4 * 1024 * 1024)
        .map_err(S2Error::Adapter)?;
    if !output.success {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.service.inventory".into(),
            host: "linux".into(),
            reason: "Cannot read system Shepherd status. Check herd and permission to access the system socket.".into(),
            siblings: vec!["system.process.inventory".into()],
        });
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|_| invalid())?;
    let (mut rows, deps) = parse(text, key, elevated)?;
    let sockets = build_pid_socket_summary();
    for row in &mut rows {
        let Some(pid) = row.pid else { continue };
        if let Some((count, exposure)) = sockets.get(&pid) {
            row.listening_ports = *count;
            row.exposure = *exposure;
        }
        if let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status"))
            && let Some(info) = parse_proc_pid_status(&status)
        {
            row.working_set_mb = info.vm_rss_kb / 1024;
        }
        if let Ok(path) = fs::read_link(format!("/proc/{pid}/exe")) {
            row.binary_path = path.to_string_lossy().into_owned();
        }
    }
    Ok((rows, deps))
}

fn invalid() -> S2Error {
    S2Error::Adapter("Incomplete or ambiguous system Shepherd inventory".into())
}

fn single<T>(slot: &mut Option<T>, value: T) -> Result<(), S2Error> {
    if slot.replace(value).is_some() {
        return Err(invalid());
    }
    Ok(())
}

// Parse only the fixed C-locale fields. In particular, never retain commands,
// running values, log paths or diagnostics in the service inventory.
fn parse(text: &str, key: Option<&str>, elevated: bool) -> Result<ServicesAndDeps, S2Error> {
    if !text.ends_with('\n') {
        return Err(invalid());
    }
    let mut rows = BTreeMap::new();
    let mut aliases = HashMap::new();
    let mut requires = BTreeMap::new();
    for block in text
        .strip_prefix("Status of ")
        .ok_or_else(invalid)?
        .split("\nStatus of ")
    {
        let (id, body) = block.split_once(":\n").ok_or_else(invalid)?;
        if id.is_empty() || id.contains(char::is_whitespace) {
            return Err(invalid());
        }
        let (mut status, mut mode, mut recovery, mut pid, mut provides, mut needs) =
            (None, None, None, None, None, None);
        let mut timer = false;
        for line in body.lines() {
            match line {
                "  It is enabled." => single(&mut mode, ServiceStartMode::manual)?,
                "  It is disabled." => single(&mut mode, ServiceStartMode::disabled)?,
                "  Will be respawned." => single(&mut recovery, ServiceRecoveryAction::restart)?,
                "  Will not be respawned." => single(&mut recovery, ServiceRecoveryAction::none)?,
                _ if line.starts_with("  Awaiting next timer alarm; service active since ") => {
                    timer = true;
                    single(&mut status, ServiceStatus::up)?;
                }
                _ => {
                    if let Some(state) = line.strip_prefix("  It is ") {
                        let state = state.strip_prefix("transient, ").unwrap_or(state);
                        let value = match state.split_whitespace().next() {
                            Some("running" | "running.") => ServiceStatus::up,
                            Some("stopped" | "stopped.") => ServiceStatus::down,
                            Some("starting" | "starting.") => ServiceStatus::starting,
                            Some("stopping" | "stopping.") => ServiceStatus::stopping,
                            _ => return Err(invalid()),
                        };
                        single(&mut status, value)?;
                    } else if let Some(raw) = line.strip_prefix("  Main PID: ") {
                        let value = raw
                            .parse::<u32>()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or_else(invalid)?;
                        single(&mut pid, u64::from(value))?;
                    } else if let Some(names) = line.strip_prefix("  Provides: ") {
                        single(&mut provides, names)?;
                    } else if let Some(names) = line.strip_prefix("  Requires: ") {
                        single(&mut needs, names)?;
                    }
                }
            }
        }
        let names = provides.ok_or_else(invalid)?;
        if names.split_whitespace().next() != Some(id) {
            return Err(invalid());
        }
        for name in names.split_whitespace() {
            if aliases.insert(name, id).is_some() {
                return Err(invalid());
            }
        }
        if let Some(names) = needs {
            requires.insert(id, names);
        }
        rows.insert(
            id,
            RawServiceAtom {
                id: id.into(),
                display_name: id.into(),
                description: String::new(),
                status: status.ok_or_else(invalid)?,
                start_mode: mode.ok_or_else(invalid)?,
                service_kind: if pid.is_some() {
                    ServiceKind::own_process
                } else {
                    ServiceKind::shared_process
                },
                pid,
                can_stop: status == Some(ServiceStatus::up)
                    && target(id)
                    && pid != Some(u64::from(std::process::id())),
                exit_code: 0,
                exit_code_meaning: String::new(),
                trigger_started: timer,
                recovery_action: recovery.ok_or_else(invalid)?,
                depends_on_count: 0,
                dependents_running: 0,
                working_set_mb: 0,
                listening_ports: 0,
                exposure: ServiceExposure::none,
                binary_path: String::new(),
                account: String::new(),
                caller_elevated: elevated,
            },
        );
    }

    // Requirements name provisions, which can be aliases of the same service.
    let mut deps = Vec::new();
    for (source, names) in requires {
        let targets: BTreeSet<_> = names
            .split_whitespace()
            .map(|name| aliases.get(name).copied().unwrap_or(name))
            .collect();
        let row = rows.get_mut(source).ok_or_else(invalid)?;
        row.depends_on_count = targets.len() as u32;
        let running = row.status == ServiceStatus::up;
        for target in targets {
            if running && let Some(row) = rows.get_mut(target) {
                row.dependents_running += 1;
            }
            deps.push(ServiceDependency {
                id: format!("dep-{}", deps.len()),
                service_id: source.into(),
                target_id: target.into(),
                relation: DependencyRelation::Required,
            });
        }
    }
    let rows = rows
        .into_values()
        .filter(|row| key.is_none_or(|id| id.eq_ignore_ascii_case(&row.id)))
        .map(ServiceRecord::from_atom)
        .collect();
    Ok((rows, Ok(deps)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Status of worker:
  It is transient, running since yesterday.
  Main PID: 42
  Command: do-not-export
  It is enabled.
  Provides: worker
  Requires: transport net
  Will be respawned.
Status of transport:
  Timed service.
  Awaiting next timer alarm; service active since yesterday.
  It is enabled.
  Provides: transport net
  Will not be respawned.
Status of file-system-/boot:
  It is stopped (one-shot).
  It is disabled.
  Provides: file-system-/boot
  Will not be respawned.
";

    #[test]
    fn preserves_native_ids_and_resolves_provisions_before_selection() {
        let (rows, edges) = parse(SAMPLE, None, true).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].status, ServiceStatus::down);
        assert_eq!(rows[0].start_mode, ServiceStartMode::disabled);
        assert_eq!(rows[1].pid, None);
        assert!(rows[1].trigger_started);
        assert_eq!(rows[1].dependents_running, 1);
        assert_eq!(rows[2].pid, Some(42));
        assert_eq!(rows[2].depends_on_count, 1);
        assert!(!format!("{rows:?}").contains("do-not-export"));
        let edges = edges.unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].target_id, "transport");
        let (point, _) = parse(SAMPLE, Some("transport"), true).unwrap();
        assert_eq!(point, rows[1..2]);
        assert!(rows[2].can_stop);
    }

    #[test]
    fn plans_only_safe_system_targets_and_verifies_process_transitions() {
        let (rows, _) = parse(SAMPLE, None, true).unwrap();
        let worker = &rows[2];
        for verb in [
            ServiceVerb::start,
            ServiceVerb::stop,
            ServiceVerb::restart,
            ServiceVerb::enable,
            ServiceVerb::disable,
        ] {
            assert!(supported(worker, verb));
            let (action, inspect, backend) = plan("worker", verb);
            assert_eq!(backend, "linux/shepherd");
            assert_eq!(
                action,
                format!("{HERD} -n 0 -s {SOCKET} -- {} worker", verb.as_str())
            );
            assert!(inspect.ends_with("-- status worker"));
        }
        for name in ["root", "shepherd", "all", "-s", "a b", "worker;id", ""] {
            let mut bad = worker.clone();
            bad.id = name.into();
            assert!(!supported(&bad, ServiceVerb::stop));
            assert!(plan(name, ServiceVerb::stop).0.is_empty());
            assert!(dispatch(&bad, ServiceVerb::stop).is_err());
        }
        let mut live = worker.clone();
        live.binary_path = "/bin/worker".into();
        let mut stopped = worker.clone();
        stopped.pid = None;
        stopped.status = ServiceStatus::down;
        assert!(matches_readback(&live, &stopped, ServiceVerb::stop));
        assert!(matches_readback(&stopped, &live, ServiceVerb::start));
        assert!(!matches_readback(&live, &live, ServiceVerb::restart));
        let mut replacement = live.clone();
        replacement.pid = Some(43);
        assert!(matches_readback(&live, &replacement, ServiceVerb::restart));
        replacement.binary_path = "/bin/unrelated".into();
        assert!(!matches_readback(&live, &replacement, ServiceVerb::restart));
        live.pid = Some(u64::from(std::process::id()));
        assert!(!supported(&live, ServiceVerb::restart));
        assert!(!supported(&live, ServiceVerb::stop));
    }

    #[test]
    fn rejects_incomplete_or_ambiguous_observations() {
        for text in [
            String::new(),
            SAMPLE.trim_end().into(),
            format!("{SAMPLE}{SAMPLE}"),
            SAMPLE.replace("PID: 42", "PID: 0"),
            SAMPLE.replace("running since", "unknown since"),
            SAMPLE.replace("  Will be respawned.\n", ""),
            SAMPLE.replace("transport net\n  Will not", "transport worker\n  Will not"),
        ] {
            assert!(parse(&text, None, false).is_err());
        }
    }
}
