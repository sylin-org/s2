mod adapter;
pub(crate) mod history;
#[cfg(target_os = "freebsd")]
mod policy;

use crate::cmd::{CMD_TIMEOUT, PROBE_TIMEOUT, run_cmd_capture};
use s2_engine::{PowerActionScheduler, S2Error};
use s2_spec::{NamespaceReceipt, PowerStatus, WolNicInfo, format_mac_address, parse_mac_address};
use serde_json::json;
use std::net::Ipv4Addr;
use std::sync::OnceLock;

/// Canonical capability backend identifier for FreeBSD `system.power.*`.
pub const POWER_BACKEND: &str = "freebsd/shutdown+acpi+ifconfig";

/// Pure comparison of FreeBSD kernel version (`freebsd-version -k`) against userland
/// version (`freebsd-version -u`).
///
/// If both versions are present and differ (e.g. a kernel security patch was installed
/// by `freebsd-update install` before rebooting), returns `(true, reasons)` with both
/// exact version strings.
pub fn parse_freebsd_version_reboot(
    kernel_version: Option<&str>,
    userland_version: Option<&str>,
) -> (bool, Vec<String>) {
    let kernel = kernel_version
        .and_then(|s| s.lines().next())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let userland = userland_version
        .and_then(|s| s.lines().next())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (kernel, userland) {
        (Some(k), Some(u)) if k != u => (
            true,
            vec![format!(
                "FreeBSD kernel version ({k}) differs from userland version ({u}); reboot required"
            )],
        ),
        _ => (false, Vec::new()),
    }
}

fn read_freebsd_version_flag(flag: &str) -> Option<String> {
    run_cmd_capture("freebsd-version", &[flag], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout_string().trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Pure parser for `sysctl -n hw.acpi.supported_sleep_state` checking for ACPI `S3` sleep support.
pub fn parse_acpi_supports_s3(output: &str) -> bool {
    output
        .split_whitespace()
        .any(|tok| tok.eq_ignore_ascii_case("S3"))
}

/// Probes whether this FreeBSD host advertises ACPI S3 suspend via `sysctl -n hw.acpi.supported_sleep_state`.
pub fn probe_supports_suspend() -> bool {
    run_cmd_capture(
        "sysctl",
        &["-n", "hw.acpi.supported_sleep_state"],
        PROBE_TIMEOUT,
    )
    .ok()
    .filter(|o| o.success)
    .map(|o| parse_acpi_supports_s3(&o.stdout_string()))
    .unwrap_or(false)
}

/// Cached ACPI S3 probe for cold capability catalog generation (`namespace_capabilities`).
pub fn cached_supports_suspend() -> bool {
    static SUPPORTS_S3: OnceLock<bool> = OnceLock::new();
    *SUPPORTS_S3.get_or_init(probe_supports_suspend)
}

fn parse_angle_tokens(line: &str) -> Option<Vec<&str>> {
    let open = line.find('<')?;
    let close = line[open + 1..].find('>')?;
    Some(
        line[open + 1..open + 1 + close]
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

fn is_loopback_iface_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("lo")
        || name
            .strip_prefix("lo")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

/// Pure parser for FreeBSD `ifconfig` / `ifconfig -m` output extracting non-loopback
/// Ethernet interfaces with MAC address (`ether`), optional IPv4 `broadcast`, and
/// `WOL_MAGIC` readiness from `options=` and `capabilities=`.
pub fn parse_ifconfig_wol(output: &str) -> Vec<WolNicInfo> {
    struct IfAcc {
        name: String,
        is_loopback: bool,
        mac: Option<String>,
        ipv4_broadcast: Option<String>,
        saw_options: bool,
        options_wol_magic: bool,
        saw_capabilities: bool,
        caps_wol_magic: bool,
    }

    impl IfAcc {
        fn into_wol_info(self) -> Option<WolNicInfo> {
            if self.is_loopback {
                return None;
            }
            let mac = self.mac?;
            let (wol_capable, wol_enabled, detail) = if self.options_wol_magic {
                (
                    Some(true),
                    Some(true),
                    Some("WOL_MAGIC enabled (ifconfig options)".to_owned()),
                )
            } else if self.saw_capabilities && self.caps_wol_magic {
                (
                    Some(true),
                    Some(false),
                    Some(format!(
                        "WOL_MAGIC supported in capabilities but disabled in options (enable via `ifconfig {} wol_magic`)",
                        self.name
                    )),
                )
            } else if self.saw_capabilities {
                (
                    Some(false),
                    Some(false),
                    Some("WOL_MAGIC not advertised in interface capabilities".to_owned()),
                )
            } else if self.saw_options {
                (
                    None,
                    Some(false),
                    Some("WOL_MAGIC not enabled in ifconfig options".to_owned()),
                )
            } else {
                (None, None, None)
            };

            Some(WolNicInfo {
                interface: self.name,
                mac,
                ipv4_broadcast: self.ipv4_broadcast,
                wol_capable,
                wol_enabled,
                detail,
            })
        }
    }

    let mut out = Vec::new();
    let mut current: Option<IfAcc> = None;

    for raw_line in output.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }
        let indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if !indented {
            if let Some(prev) = current.take()
                && let Some(info) = prev.into_wol_info()
            {
                out.push(info);
            }
            let Some((raw_name, rest)) = raw_line.split_once(':') else {
                continue;
            };
            let name = raw_name.trim().to_owned();
            if name.is_empty() {
                continue;
            }
            let header_flags_loopback = parse_angle_tokens(rest)
                .is_some_and(|flags| flags.iter().any(|f| f.eq_ignore_ascii_case("LOOPBACK")));
            current = Some(IfAcc {
                is_loopback: is_loopback_iface_name(&name) || header_flags_loopback,
                name,
                mac: None,
                ipv4_broadcast: None,
                saw_options: false,
                options_wol_magic: false,
                saw_capabilities: false,
                caps_wol_magic: false,
            });
        } else if let Some(ref mut acc) = current {
            let trimmed = raw_line.trim();
            if trimmed.starts_with("options=") {
                acc.saw_options = true;
                if let Some(flags) = parse_angle_tokens(trimmed)
                    && flags.iter().any(|f| f.eq_ignore_ascii_case("WOL_MAGIC"))
                {
                    acc.options_wol_magic = true;
                }
            } else if trimmed.starts_with("capabilities=") {
                acc.saw_capabilities = true;
                if let Some(flags) = parse_angle_tokens(trimmed)
                    && flags.iter().any(|f| f.eq_ignore_ascii_case("WOL_MAGIC"))
                {
                    acc.caps_wol_magic = true;
                }
            } else if let Some(after_ether) = trimmed
                .strip_prefix("ether ")
                .or_else(|| trimmed.strip_prefix("lladdr "))
            {
                if let Some(tok) = after_ether.split_whitespace().next()
                    && let Ok(parsed) = parse_mac_address(tok)
                {
                    acc.mac = Some(format_mac_address(parsed));
                }
            } else if trimmed.starts_with("inet ") && acc.ipv4_broadcast.is_none() {
                let mut iter = trimmed.split_whitespace();
                while let Some(tok) = iter.next() {
                    if tok == "broadcast"
                        && let Some(bcast) = iter.next()
                        && bcast.parse::<Ipv4Addr>().is_ok()
                    {
                        acc.ipv4_broadcast = Some(bcast.to_owned());
                        break;
                    }
                }
            }
        }
    }

    if let Some(last) = current
        && let Some(info) = last.into_wol_info()
    {
        out.push(info);
    }

    out
}

fn read_wol_nics() -> Vec<WolNicInfo> {
    let out = run_cmd_capture("ifconfig", &["-m"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success && !o.stdout.is_empty())
        .or_else(|| {
            run_cmd_capture("ifconfig", &[], PROBE_TIMEOUT)
                .ok()
                .filter(|o| o.success && !o.stdout.is_empty())
        });
    match out {
        Some(o) => parse_ifconfig_wol(&o.stdout_string()),
        None => Vec::new(),
    }
}

/// Reads FreeBSD host power status: reboot-required diagnostics (`freebsd-version -k` vs `-u`),
/// ACPI S3 suspend readiness, Wake-on-LAN NIC inventory (`ifconfig`), and any pending scheduled action.
pub fn read_power_status(scheduler: &PowerActionScheduler) -> PowerStatus {
    let kernel_ver = read_freebsd_version_flag("-k");
    let userland_ver = read_freebsd_version_flag("-u");
    let (reboot_required, reboot_reasons) =
        parse_freebsd_version_reboot(kernel_ver.as_deref(), userland_ver.as_deref());
    let supports_suspend = probe_supports_suspend();
    let wol_nics = read_wol_nics();
    let pending_action = scheduler.pending();

    PowerStatus {
        reboot_required,
        reboot_reasons,
        supports_suspend,
        wol_nics,
        pending_action,
    }
}

/// Plans (`dry_run = true`) or schedules a FreeBSD host power action (`reboot`, `shutdown`,
/// `suspend`, or `cancel`) with upfront elevation checks and receipt-safe handoff via
/// [`PowerActionScheduler`].
pub fn execute_power_action(
    elevated: bool,
    scheduler: &PowerActionScheduler,
    action: &str,
    delay_secs: u64,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let norm = action.trim().to_ascii_lowercase();
    match norm.as_str() {
        "reboot" | "shutdown" | "suspend" => {
            let (program, args, native_action, label) = match norm.as_str() {
                "reboot" => ("shutdown", &["-r", "now"][..], "shutdown -r now", "reboot"),
                "shutdown" => (
                    "shutdown",
                    &["-p", "now"][..],
                    "shutdown -p now",
                    "shutdown",
                ),
                "suspend" => (
                    "acpiconf",
                    &["-s", "3"][..],
                    "acpiconf -s 3",
                    "ACPI S3 suspend",
                ),
                _ => unreachable!(),
            };
            let namespace = format!("system.power.{norm}");

            if dry_run {
                return Ok(NamespaceReceipt {
                    namespace,
                    verb: "run".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: scheduler
                        .pending()
                        .as_ref()
                        .and_then(|p| serde_json::to_value(p).ok()),
                    current: Some(json!({
                        "action": norm,
                        "delay_secs": delay_secs,
                        "native_action": native_action,
                    })),
                    message: format!(
                        "Dry-run plan: would schedule FreeBSD {label} in {delay_secs}s via `{native_action}` (requires elevation; cancelable via `s2 run power.cancel`)."
                    ),
                    native_action: Some(native_action.to_owned()),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            if !elevated {
                return Ok(NamespaceReceipt {
                    namespace,
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "elevation_required".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: None,
                    current: None,
                    message: format!(
                        "Elevation required: run as root or via sudo/doas to execute `{native_action}`."
                    ),
                    native_action: Some(native_action.to_owned()),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            let prev = scheduler
                .pending()
                .as_ref()
                .and_then(|p| serde_json::to_value(p).ok());
            let scheduled =
                scheduler.schedule(norm.clone(), delay_secs, native_action, move || {
                    if run_cmd_capture(program, args, CMD_TIMEOUT).is_ok_and(|o| o.success) {
                        Ok(())
                    } else {
                        Err(S2Error::Adapter(format!("{program} power dispatch failed")))
                    }
                })?;

            Ok(NamespaceReceipt {
                namespace,
                verb: "run".into(),
                dry_run: false,
                outcome: if scheduler.waits_for_dispatch(delay_secs) {
                    "applied"
                } else {
                    "scheduled"
                }
                .into(),
                backend: POWER_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: 0,
                previous: prev,
                current: serde_json::to_value(&scheduled).ok(),
                message: scheduler.description(&scheduled),
                native_action: Some(native_action.to_owned()),
                inspect_cmd: Some("s2 get power".into()),
            })
        }
        "cancel" => {
            let native_action = "cancel scheduled S² power action".to_owned();
            if dry_run {
                let pending = scheduler.pending();
                let message = match &pending {
                    Some(p) => format!(
                        "Dry-run plan: would cancel pending `{}` power action (`{}`).",
                        p.action, p.native_action
                    ),
                    None => "Dry-run plan: no pending power action is currently scheduled.".into(),
                };
                return Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: pending.as_ref().and_then(|p| serde_json::to_value(p).ok()),
                    current: Some(json!(null)),
                    message,
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            if !elevated {
                return Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "elevation_required".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: scheduler
                        .pending()
                        .as_ref()
                        .and_then(|p| serde_json::to_value(p).ok()),
                    current: None,
                    message:
                        "Elevation required: run as root or via sudo/doas to cancel a scheduled power action."
                            .into(),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            match scheduler.cancel() {
                Some(prev) => Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "applied".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: serde_json::to_value(&prev).ok(),
                    current: Some(json!(null)),
                    message: format!(
                        "Cancelled pending `{}` power action (`{}`).",
                        prev.action, prev.native_action
                    ),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                }),
                None => Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: false,
                    outcome: "no_op".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: None,
                    current: Some(json!(null)),
                    message: "No pending power action is currently scheduled.".into(),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                }),
            }
        }
        other => Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.power.{other}"),
            host: "freebsd".into(),
            reason: format!("unsupported FreeBSD power action `{other}`"),
            siblings: vec![
                "system.power.reboot".into(),
                "system.power.shutdown".into(),
                "system.power.suspend".into(),
                "system.power.cancel".into(),
            ],
        }),
    }
}

#[cfg(test)]
mod tests;
