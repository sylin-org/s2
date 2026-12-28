use crate::command::{CMD_TIMEOUT, run_cmd_capture};
use crate::identity::InitSystem;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue, validate_hostname,
};
use serde_json::json;
use std::fs;
use std::time::Instant;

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
            InitSystem::S6 | InitSystem::Unknown => "linux/hostname",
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
        InitSystem::Runit | InitSystem::S6 | InitSystem::Unknown => {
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
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if args.is_empty() {
        return Err(S2Error::Parse {
            message: "missing hostname value for `system.host.name`".into(),
            hint: "Example: `s2 set system.host.name node-01 --dry-run`".into(),
        });
    }
    if args.len() > 1 {
        return Err(S2Error::Query {
            domain: "system.host.name".into(),
            message: format!(
                "invalid hostname `{}`: expected a single RFC-1123 label without whitespace",
                args.join(" ")
            ),
            hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`).".into(),
        });
    }
    let target = validate_hostname(&args[0]).map_err(|msg| S2Error::Query {
        domain: "system.host.name".into(),
        message: msg,
        hint:
            "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `node-01`)."
                .into(),
    })?;

    let (backend, native_action, is_declarative) =
        plan_linux_set_hostname(init, is_nixos, current, &target);

    if dry_run {
        let message = if is_declarative {
            format!(
                "Dry-run plan (NixOS declarative): set `networking.hostName = \"{target}\";` in /etc/nixos/configuration.nix and run `sudo nixos-rebuild switch` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
            )
        } else if current == target {
            format!(
                "Dry-run plan: host is already named `{target}`; no change required (mDNS/Koi identity unchanged)"
            )
        } else {
            format!(
                "Dry-run plan: would rename host `{current}` -> `{target}` via `{native_action}` (requires elevation; restart S² daemon / Koi to re-register mDNS & mesh identity)"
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
            message: format!("Host is already named `{target}`; no change required."),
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
        InitSystem::Runit | InitSystem::S6 | InitSystem::Unknown => {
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
        current: Some(json!(target)),
        message: format!(
            "Renamed host `{current}` -> `{target}` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.host.name".into()),
    })
}

pub(crate) fn set_system_name(
    init: InitSystem,
    host: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let current = crate::host::read_hostname();
    let is_nixos = detect_is_nixos();
    set_system_name_with_context(init, is_nixos, host, &current, args, dry_run)
}

#[cfg(test)]
mod tests;
