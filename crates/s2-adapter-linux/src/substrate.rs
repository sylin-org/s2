use crate::identity::InitSystem;
use s2_engine::S2Error;
use s2_spec::NamespaceReceipt;
use serde_json::json;
use std::path::Path;

#[cfg(unix)]
use crate::command::command_in_path;
#[cfg(unix)]
use std::process::{Command, Stdio};

/// Canonical backend identifier for `system.substrate.*` on Linux.
pub fn substrate_backend_for(init: InitSystem) -> &'static str {
    match init {
        InitSystem::Systemd => "linux/systemd-unit",
        InitSystem::OpenRc => "linux/openrc-service",
        InitSystem::Runit => "linux/runit-sv",
        InitSystem::S6 | InitSystem::Unknown => "linux/foreground",
    }
}

/// Detects whether an OS supervisor unit manages S² from injectable filesystem paths.
pub fn detect_substrate_supervisor_from(
    init: InitSystem,
    systemd_etc_unit: &Path,
    systemd_lib_unit: &Path,
    runit_service: &Path,
    openrc_init: &Path,
) -> (String, bool) {
    match init {
        InitSystem::Systemd if systemd_etc_unit.exists() || systemd_lib_unit.exists() => {
            ("systemd (s2.service)".into(), true)
        }
        InitSystem::Runit if runit_service.exists() => ("runit (s2)".into(), true),
        InitSystem::OpenRc if openrc_init.exists() => ("openrc (s2)".into(), true),
        _ => ("foreground".into(), false),
    }
}

/// Detects the OS supervisor managing S² on the live Linux host.
pub fn detect_substrate_supervisor(init: InitSystem) -> (String, bool) {
    if init == InitSystem::Systemd
        && std::env::var_os("HOME").is_some_and(|home| {
            Path::new(&home)
                .join(".config/systemd/user/s2.service")
                .is_file()
        })
    {
        return ("systemd --user (s2.service)".into(), true);
    }
    detect_substrate_supervisor_from(
        init,
        Path::new("/etc/systemd/system/s2.service"),
        Path::new("/usr/lib/systemd/system/s2.service"),
        Path::new("/var/service/s2"),
        Path::new("/etc/init.d/s2"),
    )
}

/// Native supervisor restart command for [`InitSystem`].
pub fn native_substrate_restart_command(init: InitSystem) -> Option<&'static str> {
    match init {
        InitSystem::Systemd => Some("systemctl restart s2.service"),
        InitSystem::Runit => Some("sv restart s2"),
        InitSystem::OpenRc => Some("rc-service s2 restart"),
        InitSystem::S6 | InitSystem::Unknown => None,
    }
}

/// Pure/injectable implementation of `system.substrate.restart`.
pub fn execute_substrate_restart_with_supervisor(
    init: InitSystem,
    supervisor: &str,
    restart_supported: bool,
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let Some(native_cmd) = native_substrate_restart_command(init).filter(|_| restart_supported)
    else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: "linux".into(),
            reason: "S² is running in foreground mode without a managed OS supervisor (expected /etc/systemd/system/s2.service, /var/service/s2, or /etc/init.d/s2)".into(),
            siblings: vec!["system.substrate".into()],
        });
    };

    let user = init == InitSystem::Systemd && supervisor == "systemd --user (s2.service)";
    let native_cmd = if user {
        "systemctl --user restart s2.service"
    } else {
        native_cmd
    };
    let backend = substrate_backend_for(init).to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: !user,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({ "supervisor": supervisor, "delay_ms": 500 })),
            message: format!(
                "[dry-run] Would restart S² substrate via `{supervisor}` (`{native_cmd}`) after 500ms receipt flush delay."
            ),
            native_action: Some(native_cmd.to_owned()),
            inspect_cmd: Some("s2 get substrate".into()),
        });
    }

    if !elevated && !user {
        return Err(S2Error::Adapter(
            "elevation required: `system.substrate.restart` requires root/sudo privileges to restart the OS supervisor unit".into(),
        ));
    }

    #[cfg(unix)]
    {
        let script = format!("sleep 0.5 && exec {native_cmd}");
        let spawn_res = if command_in_path("setsid") {
            Command::new("setsid")
                .args(["sh", "-c", &script])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        } else {
            Command::new("sh")
                .args(["-c", &script])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        spawn_res.map_err(|e| {
            S2Error::Adapter(format!(
                "failed to spawn detached delayed restart (`{native_cmd}`): {e}"
            ))
        })?;

        Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend,
            elevation_required: !user,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({ "supervisor": supervisor, "delay_ms": 500 })),
            message: format!(
                "Scheduled detached S² substrate restart in 500ms via `{supervisor}` (`{native_cmd}`)."
            ),
            native_action: Some(native_cmd.to_owned()),
            inspect_cmd: Some("s2 get substrate".into()),
        })
    }
    #[cfg(not(unix))]
    {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: "linux".into(),
            reason: format!(
                "live Linux supervisor restart (`{native_cmd}`) is only available on Linux hosts"
            ),
            siblings: vec!["system.substrate".into()],
        })
    }
}

/// Restarts the S² substrate daemon cleanly via its detected Linux init supervisor after a 500ms
/// detached flush delay so HTTP/CLI receipts return cleanly.
pub fn execute_substrate_restart(
    init: InitSystem,
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let (supervisor, supported) = detect_substrate_supervisor(init);
    execute_substrate_restart_with_supervisor(init, &supervisor, supported, elevated, dry_run)
}

#[cfg(test)]
mod tests;
