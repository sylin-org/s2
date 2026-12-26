use crate::elapsed_ms;
use crate::win32_util::to_wide;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue, validate_hostname,
};
use std::time::Instant;
use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, SetComputerNameExW,
};
use windows::core::PCWSTR;

pub const HOSTNAME_BACKEND: &str = "windows/win32-computer-name";

pub(super) fn get_system_name_report() -> NamespaceReadReport {
    let value = crate::host::read_hostname();
    NamespaceReadReport {
        namespace: "system.host.name".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Privileged,
        backend: HOSTNAME_BACKEND.into(),
        value: NamespaceValue::String { value },
    }
}

fn set_physical_dns_hostname(target: &str) -> Result<(), S2Error> {
    let wide = to_wide(target);
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 string buffer for the call duration.
    let res = unsafe { SetComputerNameExW(ComputerNamePhysicalDnsHostname, PCWSTR(wide.as_ptr())) };
    match res {
        Ok(()) => Ok(()),
        Err(err) => {
            if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                Err(S2Error::Adapter(format!(
                    "elevation required (ERROR_ACCESS_DENIED): failed to rename Windows host to `{target}` via SetComputerNameExW; re-run from an Administrator terminal"
                )))
            } else {
                Err(S2Error::Adapter(format!(
                    "SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"{target}\") failed: {err}"
                )))
            }
        }
    }
}

pub(super) fn set_system_name(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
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

    let native_action =
        format!("SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"{target}\")");

    if dry_run {
        // Dry-run performs ZERO Win32 calls.
        let prev = std::env::var("COMPUTERNAME")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let prev_display = prev.as_deref().unwrap_or("localhost");
        let message = if prev.as_deref() == Some(target.as_str()) {
            format!(
                "Dry-run plan: host is already named `{target}`; no change required (reboot required for full Windows DNS hostname convergence when renaming)"
            )
        } else {
            format!(
                "Dry-run plan: would rename Windows host `{prev_display}` -> `{target}` via `{native_action}` (requires Administrator elevation; reboot required for full Windows DNS hostname convergence and mDNS/Koi re-registration)"
            )
        };
        return Ok(NamespaceReceipt {
            namespace: "system.host.name".into(),
            verb: "set".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: HOSTNAME_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: prev.map(|p| serde_json::json!(p)),
            current: Some(serde_json::json!(target)),
            message,
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.host.name".into()),
        });
    }

    let current = crate::host::read_hostname();
    if current == target {
        return Ok(NamespaceReceipt {
            namespace: "system.host.name".into(),
            verb: "set".into(),
            dry_run: false,
            outcome: "no_op".into(),
            backend: HOSTNAME_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(serde_json::json!(current)),
            current: Some(serde_json::json!(target)),
            message: format!("Host is already named `{target}`; no change required."),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get system.host.name".into()),
        });
    }

    let t0 = Instant::now();
    set_physical_dns_hostname(&target)?;

    Ok(NamespaceReceipt {
        namespace: "system.host.name".into(),
        verb: "set".into(),
        dry_run: false,
        outcome: "applied_pending_reboot".into(),
        backend: HOSTNAME_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!(current)),
        current: Some(serde_json::json!(target)),
        message: format!(
            "Updated Windows physical DNS hostname `{current}` -> `{target}`; reboot required for full Windows DNS hostname convergence and mDNS/Koi re-registration"
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.host.name".into()),
    })
}
