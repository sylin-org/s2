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
        InitSystem::Shepherd => "linux/shepherd",
        InitSystem::S6 | InitSystem::Unknown => "linux/foreground",
    }
}

use s2_engine::registration::{self as reg, Scope};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Registration {
    Systemd(Scope),
    OpenRc,
    Runit,
    Shepherd(u32),
}

impl Registration {
    fn plan(self) -> (&'static str, &'static str, bool) {
        match self {
            Self::Systemd(Scope::Machine) => {
                ("systemd (s2.service)", "systemctl restart s2.service", true)
            }
            Self::Systemd(Scope::User) => (
                "systemd --user (s2.service)",
                "systemctl --user restart s2.service",
                false,
            ),
            Self::OpenRc => ("openrc (s2)", "rc-service s2 restart", true),
            Self::Shepherd(_) => (
                "Shepherd (s2)",
                "/run/current-system/profile/bin/herd -n 0 -s /var/run/shepherd/socket -- restart s2",
                true,
            ),
            Self::Runit => ("runit (s2)", "sv restart s2", true),
        }
    }
}

fn resolve(
    init: InitSystem,
    scope: Option<Scope>,
    home: Option<&Path>,
    owned: impl Fn(&Path) -> bool,
) -> Option<Registration> {
    match (scope?, init) {
        (Scope::User, InitSystem::Systemd)
            if home.is_some_and(|h| h.is_absolute() && owned(&h.join(reg::USER_UNIT))) =>
        {
            Some(Registration::Systemd(Scope::User))
        }
        (Scope::Machine, InitSystem::Systemd)
            if owned(Path::new(reg::SYSTEM_UNIT)) || owned(Path::new(reg::NIXOS)) =>
        {
            Some(Registration::Systemd(Scope::Machine))
        }
        (Scope::Machine, InitSystem::OpenRc) if owned(Path::new(reg::OPENRC)) => {
            Some(Registration::OpenRc)
        }
        (Scope::Machine, InitSystem::Runit) if owned(Path::new(reg::RUNIT)) => {
            Some(Registration::Runit)
        }
        _ => None,
    }
}

fn shepherd_owner(
    scope: Option<Scope>,
    one_shot: bool,
    pid: u32,
    caller: u32,
    environment: &[u8],
) -> Option<Registration> {
    let allowed = match scope {
        Some(Scope::Machine) => pid == caller,
        None => one_shot && pid != caller,
        Some(Scope::User) => false,
    };
    (allowed
        && environment
            .split(|b| *b == 0)
            .any(|entry| entry == b"S2_STARTUP_SCOPE=machine"))
    .then_some(Registration::Shepherd(pid))
}

fn shepherd_registration(one_shot: bool) -> Option<Registration> {
    use std::io::Read;
    let scope = Scope::active();
    if !one_shot && scope != Some(Scope::Machine) {
        return None;
    }
    let pid = crate::services::shepherd::daemon_pid()?;
    // A local administration CLI must be running the installed daemon's
    // exact executable. A serving process must itself be the registered PID.
    let proc = Path::new("/proc").join(pid.to_string());
    if std::fs::read_link(proc.join("exe")).ok()? != std::env::current_exe().ok()? {
        return None;
    }
    let mut environment = Vec::new();
    std::fs::File::open(proc.join("environ"))
        .ok()?
        .take(65536)
        .read_to_end(&mut environment)
        .ok()?;
    shepherd_owner(scope, one_shot, pid, std::process::id(), &environment)
}

#[cfg(unix)]
fn schedule_shepherd(pid: u32, action: &str) -> std::io::Result<std::process::Child> {
    const BIN: &str = "/run/current-system/profile/bin";
    // Detach before stopping our own process group. Recheck the pinned PID
    // after flushing the receipt so a concurrent replacement is left alone.
    let script = format!(
        "{BIN}/sleep 0.5 && {BIN}/timeout 5 {BIN}/herd -n 0 -s {} -- status s2 | \
         {BIN}/grep -Fxq '  Main PID: {pid}' && exec {BIN}/timeout 30 {action}",
        crate::services::shepherd::SOCKET
    );
    Command::new(format!("{BIN}/setsid"))
        .args([&format!("{BIN}/sh"), "-c", &script])
        .env_clear()
        .env("PATH", BIN)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

fn active(init: InitSystem) -> Option<Registration> {
    if init == InitSystem::Shepherd {
        return shepherd_registration(false);
    }
    let home = std::env::var_os("HOME");
    resolve(
        init,
        Scope::active(),
        home.as_deref().map(Path::new),
        |path| {
            reg::managed(path).unwrap_or(false)
                && (path != Path::new(reg::RUNIT)
                    || Path::new(reg::RUNIT_LINK)
                        .join("run")
                        .canonicalize()
                        .is_ok_and(|p| p == path))
        },
    )
}

pub fn detect_substrate_supervisor(init: InitSystem) -> (String, bool) {
    active(init).map_or_else(
        || ("foreground".into(), false),
        |value| (value.plan().0.into(), true),
    )
}

fn execute_substrate_restart_with_supervisor(
    init: InitSystem,
    registration: Option<Registration>,
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let Some((supervisor, native_cmd, needs_admin)) = registration.map(Registration::plan) else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: "linux".into(),
            reason: "No matching managed startup registration in this process scope".into(),
            siblings: vec!["system.substrate".into()],
        });
    };
    let backend = substrate_backend_for(init).to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: needs_admin,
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

    if !elevated && needs_admin {
        return Err(S2Error::Adapter(
            "elevation required: `system.substrate.restart` requires root/sudo privileges to restart the OS supervisor unit".into(),
        ));
    }

    #[cfg(unix)]
    {
        let script = format!("sleep 0.5 && exec {native_cmd}");
        let spawn_res = if let Some(Registration::Shepherd(pid)) = registration {
            schedule_shepherd(pid, native_cmd)
        } else if command_in_path("setsid") {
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
            outcome: "scheduled".into(),
            backend,
            elevation_required: needs_admin,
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
    restart(init, elevated, dry_run, false)
}

pub(crate) fn restart(
    init: InitSystem,
    elevated: bool,
    dry_run: bool,
    one_shot: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let registration = if init == InitSystem::Shepherd && one_shot && elevated {
        shepherd_registration(true)
    } else {
        active(init)
    };
    execute_substrate_restart_with_supervisor(init, registration, elevated, dry_run)
}

#[cfg(test)]
mod tests;
