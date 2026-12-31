use crate::command::{CMD_TIMEOUT, run_cmd_capture};
use crate::identity::InitSystem;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue,
};
use serde_json::json;
use std::fs;
use std::time::Instant;

mod discovery;

/// Detects whether this Linux host is NixOS (`/etc/NIXOS` or `os-release` mentions NixOS).
pub fn detect_is_nixos() -> bool {
    if std::path::Path::new("/etc/NIXOS").exists() {
        return true;
    }
    let os_release = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    let info = crate::host::parse_os_release(&os_release);
    info.pretty_name.to_ascii_lowercase().contains("nixos")
        || os_release.to_ascii_lowercase().contains("id=nixos")
}

/// Returns the canonical backend label for `system.host.name` based on init system and NixOS flag.
pub fn hostname_backend_for(init: InitSystem, is_nixos: bool) -> &'static str {
    if is_nixos {
        "linux/nixos-declarative"
    } else {
        match init {
            InitSystem::Systemd => "linux/hostnamectl",
            InitSystem::OpenRc => "linux/openrc-hostname",
            InitSystem::Runit => "linux/runit-hostname",
            InitSystem::Shepherd | InitSystem::S6 | InitSystem::Unknown => "linux/hostname",
        }
    }
}

/// Pure planner for Linux `set system.host.name <hostname>` across NixOS, systemd, OpenRC, runit, and fallback.
///
/// Returns `(backend, native_action, is_declarative)`.
pub fn plan_linux_set_hostname(
    init: InitSystem,
    is_nixos: bool,
    _current: &str,
    target: &str,
) -> (String, String, bool) {
    let backend = hostname_backend_for(init, is_nixos).to_owned();
    if is_nixos {
        let native_action = format!(
            "Set `networking.hostName = \"{target}\";` in /etc/nixos/configuration.nix and run `sudo nixos-rebuild switch`"
        );
        return (backend, native_action, true);
    }
    let native_action = match init {
        InitSystem::Systemd => format!("hostnamectl set-hostname {target}"),
        InitSystem::OpenRc => {
            format!("printf '%s\\n' {target} > /etc/hostname && hostname -F /etc/hostname")
        }
        InitSystem::Runit | InitSystem::Shepherd | InitSystem::S6 | InitSystem::Unknown => {
            format!("printf '%s\\n' {target} > /etc/hostname && hostname {target}")
        }
    };
    (backend, native_action, false)
}

pub(crate) fn get_system_name(init: InitSystem) -> NamespaceReadReport {
    let value = crate::host::read_hostname();
    let backend = hostname_backend_for(init, detect_is_nixos()).to_owned();
    NamespaceReadReport {
        namespace: "system.host.name".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Privileged,
        backend,
        value: NamespaceValue::String { value },
    }
}

pub(crate) fn set_system_name_with_context(
    init: InitSystem,
    is_nixos: bool,
    host: &str,
    current: &str,
    name: &s2_engine::intent::HostName,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let target = name.as_str().to_owned();

    let (backend, native_action, is_declarative) =
        plan_linux_set_hostname(init, is_nixos, current, &target);

    if dry_run {
        let message = if is_declarative {
            format!(
                "NixOS manages hostnames declaratively. Set `networking.hostName = \"{target}\";` in /etc/nixos/configuration.nix and run `sudo nixos-rebuild switch`. Discovery may take time to reflect the new name."
            )
        } else if current == target {
            format!("Host is already named `{target}`. No change required.")
        } else {
            format!(
                "Would rename host `{current}` -> `{target}` via `{native_action}`. Requires elevation. Update matching loopback aliases and the running Avahi name if they follow the old hostname. Discovery may take time to reflect the new name."
            )
        };
        return Ok(NamespaceReceipt {
            namespace: "system.host.name".into(),
            verb: "set".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(json!(current)),
            current: Some(json!(target)),
            message,
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.host.name".into()),
        });
    }

    if is_declarative {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.host.name".into(),
            host: host.to_owned(),
            reason: format!(
                "NixOS manages hostnames declaratively and will not be mutated imperatively; set `networking.hostName = \"{target}\";` in /etc/nixos/configuration.nix and run `sudo nixos-rebuild switch`"
            ),
            siblings: Vec::new(),
        });
    }

    if current == target {
        return Ok(NamespaceReceipt {
            namespace: "system.host.name".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "no_op".into(),
            backend,
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(json!(current)),
            current: Some(json!(target)),
            message: format!("Host is already named `{target}`. No change required."),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.host.name".into()),
        });
    }

    let started = Instant::now();
    match init {
        InitSystem::Systemd => {
            let out = run_cmd_capture("hostnamectl", &["set-hostname", &target], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let low = stderr.to_ascii_lowercase();
                if low.contains("permission")
                    || low.contains("access denied")
                    || low.contains("not authorized")
                    || low.contains("authentication")
                    || low.contains("polkit")
                    || low.contains("operation not permitted")
                {
                    return Err(S2Error::Adapter(format!(
                        "permission denied executing `hostnamectl set-hostname {target}` (root/sudo elevation required): {stderr}"
                    )));
                }
                return Err(S2Error::Adapter(format!(
                    "`hostnamectl set-hostname {target}` failed (ensure root/sudo elevation): {stderr}"
                )));
            }
        }
        InitSystem::OpenRc => {
            fs::write("/etc/hostname", format!("{target}\n")).map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    S2Error::Adapter(
                        "permission denied writing `/etc/hostname` (root/sudo/doas elevation required to rename host)"
                            .into(),
                    )
                } else {
                    S2Error::Adapter(format!("failed to write `/etc/hostname`: {e}"))
                }
            })?;
            let out = run_cmd_capture("hostname", &["-F", "/etc/hostname"], CMD_TIMEOUT)
                .or_else(|_| run_cmd_capture("hostname", &[&target], CMD_TIMEOUT))
                .map_err(S2Error::Adapter)?;
            if !out.success {
                let fallback = run_cmd_capture("hostname", &[&target], CMD_TIMEOUT)
                    .map_err(S2Error::Adapter)?;
                if !fallback.success {
                    let stderr = String::from_utf8_lossy(&fallback.stderr).trim().to_owned();
                    return Err(S2Error::Adapter(format!(
                        "failed to apply live hostname `{target}` (root/sudo/doas elevation required): {stderr}"
                    )));
                }
            }
        }
        InitSystem::Runit | InitSystem::Shepherd | InitSystem::S6 | InitSystem::Unknown => {
            fs::write("/etc/hostname", format!("{target}\n")).map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    S2Error::Adapter(
                        "permission denied writing `/etc/hostname` (root/sudo/doas elevation required to rename host)"
                            .into(),
                    )
                } else {
                    S2Error::Adapter(format!("failed to write `/etc/hostname`: {e}"))
                }
            })?;
            let out =
                run_cmd_capture("hostname", &[&target], CMD_TIMEOUT).map_err(S2Error::Adapter)?;
            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                return Err(S2Error::Adapter(format!(
                    "failed to apply live hostname `{target}` (root/sudo/doas elevation required): {stderr}"
                )));
            }
        }
    }

    let observed = crate::host::read_hostname();
    if !observed.eq_ignore_ascii_case(&target) {
        return Err(S2Error::Adapter(format!(
            "Requested hostname {target}, but the kernel reports {observed}. Local aliases were left unchanged."
        )));
    }
    let mut message = format!(
        "Renamed host {current} -> {observed}. Discovery may take time to reflect the new name."
    );
    discovery::follow_rename(current, &observed, &mut message);
    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    Ok(NamespaceReceipt {
        namespace: "system.host.name".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: true,
        elapsed_ms,
        previous: Some(json!(current)),
        current: Some(json!(observed)),
        message,
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.host.name".into()),
    })
}

pub(crate) fn set_system_name(
    init: InitSystem,
    host: &str,
    name: &s2_engine::intent::HostName,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    // Keep the old label and its dependent updates together across concurrent requests.
    static RENAME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = RENAME.lock().unwrap_or_else(|e| e.into_inner());
    let current = crate::host::read_hostname();
    let is_nixos = detect_is_nixos();
    set_system_name_with_context(init, is_nixos, host, &current, name, dry_run)
}

#[cfg(test)]
mod tests;
