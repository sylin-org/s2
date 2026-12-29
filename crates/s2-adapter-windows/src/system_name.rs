use crate::elapsed_ms;
use crate::win32_util::to_wide;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue,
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

pub(super) fn set_system_name(
    name: &s2_engine::intent::HostName,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let target = name.as_str().to_owned();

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
            format!("Host is already named `{target}`. No change required.")
        } else {
            format!(
                "Would rename Windows host `{prev_display}` -> `{target}` via `{native_action}`. Requires Administrator elevation. Windows needs a reboot to activate the new name."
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
            message: format!("Host is already named `{target}`. No change required."),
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
            "Windows accepted the rename from `{current}` to `{target}`. A reboot is required to activate the new name."
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get system.host.name".into()),
    })
}
