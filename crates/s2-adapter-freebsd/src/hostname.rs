use crate::cmd::{CMD_TIMEOUT, run_cmd_capture};
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue, validate_hostname,
};
use serde_json::json;
use std::time::Instant;

const HOSTNAME_BACKEND: &str = "freebsd/hostname+sysrc";

fn read_freebsd_hostname() -> Result<String, S2Error> {
    if let Ok(out) = run_cmd_capture("sysctl", &["-n", "kern.hostname"], CMD_TIMEOUT)
        && out.success
    {
        let trimmed = out.stdout_string().trim().to_owned();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    let out = run_cmd_capture("hostname", &[], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to read FreeBSD hostname: {e}")))?;
    if !out.success {
        return Err(S2Error::Adapter(format!(
            "`hostname` failed: {}",
            out.stderr_string().trim()
        )));
    }
    let trimmed = out.stdout_string().trim().to_owned();
    if trimmed.is_empty() {
        return Err(S2Error::Adapter(
            "FreeBSD hostname returned empty string".into(),
        ));
    }
    Ok(trimmed)
}

/// Pure dry-run planner for FreeBSD `set system.host.name <hostname>` (zero subprocesses).
pub fn plan_freebsd_set_hostname(current: &str, target: &str) -> NamespaceReceipt {
    let native_action = format!("hostname {target} && sysrc hostname=\"{target}\"");
    let message = if current == target {
        format!(
            "Dry-run plan: host is already named `{target}`; no change required (mDNS/Koi identity unchanged)"
        )
    } else {
        format!(
            "Dry-run plan: would rename FreeBSD host `{current}` -> `{target}` via `{native_action}` (requires elevation; restart S² daemon / Koi to re-register mDNS & mesh identity)"
        )
    };
    NamespaceReceipt {
        namespace: "system.host.name".into(),
        verb: "set".into(),
        dry_run: true,
        outcome: "planned_dry_run".into(),
        backend: HOSTNAME_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: 0,
        previous: Some(json!(current)),
        current: Some(json!(target)),
        message,
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.host.name".into()),
    }
}

pub(crate) fn get_system_name() -> Result<NamespaceReadReport, S2Error> {
    let value = read_freebsd_hostname()?;
    Ok(NamespaceReadReport {
        namespace: "system.host.name".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Privileged,
        backend: HOSTNAME_BACKEND.into(),
        value: NamespaceValue::String { value },
    })
}

pub(crate) fn set_system_name(
    host: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if args.is_empty() {
        return Err(S2Error::Parse {
            message: "missing hostname value for `system.host.name`".into(),
            hint: "Example: `s2 set system.host.name bsd-node-01 --dry-run`".into(),
        });
    }
    if args.len() > 1 {
        return Err(S2Error::Query {
            domain: "system.host.name".into(),
            message: format!(
                "invalid hostname `{}`: expected a single RFC-1123 label without whitespace",
                args.join(" ")
            ),
            hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `bsd-node-01`).".into(),
        });
    }
    let target = validate_hostname(&args[0]).map_err(|msg| S2Error::Query {
        domain: "system.host.name".into(),
        message: msg,
        hint: "Use a single RFC-1123 label (1..=63 ASCII letters, digits, and `-`, e.g. `bsd-node-01`).".into(),
    })?;

    if dry_run {
        return Ok(plan_freebsd_set_hostname(host, &target));
    }

    let current = read_freebsd_hostname().unwrap_or_else(|_| host.to_owned());
    let native_action = format!("hostname {target} && sysrc hostname=\"{target}\"");
    if current == target {
        return Ok(NamespaceReceipt {
            namespace: "system.host.name".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "no_op".into(),
            backend: HOSTNAME_BACKEND.into(),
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
    let out_live = run_cmd_capture("hostname", &[&target], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `hostname {target}`: {e}")))?;
    if !out_live.success {
        return Err(S2Error::Adapter(format!(
            "`hostname {target}` failed (root privileges required): {}",
            out_live.stderr_string().trim()
        )));
    }

    let sysrc_arg = format!("hostname={target}");
    let out_sysrc = run_cmd_capture("sysrc", &[&sysrc_arg], CMD_TIMEOUT)
        .map_err(|e| S2Error::Adapter(format!("failed to execute `sysrc {sysrc_arg}`: {e}")))?;
    if !out_sysrc.success {
        return Err(S2Error::Adapter(format!(
            "`sysrc {sysrc_arg}` failed (root privileges required): {}",
            out_sysrc.stderr_string().trim()
        )));
    }

    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    Ok(NamespaceReceipt {
        namespace: "system.host.name".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: HOSTNAME_BACKEND.into(),
        elevation_required: true,
        elapsed_ms,
        previous: Some(json!(current)),
        current: Some(json!(target)),
        message: format!(
            "Renamed FreeBSD host `{current}` -> `{target}` via `{native_action}` (restart S² daemon / Koi to re-register mDNS & mesh identity)"
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.host.name".into()),
    })
}
