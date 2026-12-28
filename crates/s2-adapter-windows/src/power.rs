mod policy;
use crate::lifecycle::{SUBPROCESS_TIMEOUT, run_bounded_command};
use crate::win32_util::read_reg_string;
use crate::{HOST_LABEL, WindowsAdapter, battery, diagnostics, elapsed_ms, identity, thermal};
use s2_engine::{HostAdapter, PowerActionScheduler, PowerAdapter, S2Error};
use s2_spec::{NamespaceReceipt, PowerStatus, format_mac_address};
use std::net::Ipv4Addr;
use std::time::Instant;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

mod ffi;

pub const POWER_BACKEND: &str = "windows/win32-power+iphelper";

const SHUTDOWN_EXE: &str = r"C:\Windows\System32\shutdown.exe";

/// Computes the directed IPv4 subnet broadcast address from a unicast IPv4 address
/// and its CIDR prefix length (`0..=32`).
pub(crate) fn ipv4_subnet_broadcast(addr: Ipv4Addr, prefix_len: u8) -> Option<Ipv4Addr> {
    if prefix_len > 32 {
        return None;
    }
    let ip = u32::from(addr);
    let host_mask = if prefix_len == 0 {
        u32::MAX
    } else if prefix_len == 32 {
        0
    } else {
        u32::MAX >> prefix_len
    };
    Some(Ipv4Addr::from(ip | host_mask))
}

/// Detects a staged Windows computer rename by comparing the active and pending
/// computer name registry values case-insensitively.
pub(crate) fn pending_rename_reason(
    active_name: Option<&str>,
    pending_name: Option<&str>,
) -> Option<String> {
    let active = active_name.map(str::trim).filter(|s| !s.is_empty())?;
    let pending = pending_name.map(str::trim).filter(|s| !s.is_empty())?;
    if !active.eq_ignore_ascii_case(pending) {
        Some(format!("Pending host rename: {active} → {pending}"))
    } else {
        None
    }
}

/// Validates a 6-byte hardware MAC address (rejecting all-zero and broadcast MACs)
/// and formats it as lowercase colon-separated hex (`aa:bb:cc:dd:ee:ff`).
pub(crate) fn format_mac_if_valid(bytes: &[u8]) -> Option<String> {
    if bytes.len() != 6 {
        return None;
    }
    let mac = [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]];
    if mac == [0; 6] || mac == [0xFF; 6] {
        return None;
    }
    Some(format_mac_address(mac))
}

// ============================================================================
// Power (`system.power.*`)
// ============================================================================

/// Returns `true` when Windows reports S1-S3 system suspend support.
pub fn supports_suspend() -> bool {
    ffi::is_pwr_suspend_allowed()
}

/// Reads live Windows host power readiness, reboot-required registry indicators,
/// physical Wake-on-LAN NIC inventory, and any scheduled pending power action.
pub fn read_power_status(scheduler: &PowerActionScheduler) -> PowerStatus {
    let mut reboot_reasons = Vec::new();

    // 1. Active vs pending computer name (staged rename requires reboot).
    let active_name = read_reg_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\ComputerName\ActiveComputerName",
        "ComputerName",
    );
    let pending_name = read_reg_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\ComputerName\ComputerName",
        "ComputerName",
    );
    if let Some(reason) = pending_rename_reason(active_name.as_deref(), pending_name.as_deref()) {
        reboot_reasons.push(reason);
    }

    // 2. Windows Update RebootRequired key.
    if ffi::reg_key_exists(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
    ) {
        reboot_reasons.push("Windows Update requires a reboot".into());
    }

    // 3. Component Based Servicing (CBS) RebootPending key.
    if ffi::reg_key_exists(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
    ) {
        reboot_reasons.push("Windows Servicing (CBS) has a pending reboot".into());
    }

    let reboot_required = !reboot_reasons.is_empty();
    let supports_suspend = ffi::is_pwr_suspend_allowed();
    let wol_nics = ffi::enumerate_wol_nics();
    let pending_action = scheduler.pending();

    PowerStatus {
        reboot_required,
        reboot_reasons,
        supports_suspend,
        wol_nics,
        pending_action,
    }
}

/// Executes or dry-run plans a Windows host power action (`reboot`, `shutdown`, `suspend`, `cancel`).
pub fn execute_power_action(
    elevated: bool,
    scheduler: &PowerActionScheduler,
    action: &str,
    delay_secs: u64,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let normalized = action.trim().to_ascii_lowercase();

    match normalized.as_str() {
        "reboot" | "shutdown" => {
            let (flag, verb_label) = if normalized == "reboot" {
                ("/r", "reboot")
            } else {
                ("/s", "shutdown")
            };
            let native_action = format!("{SHUTDOWN_EXE} {flag} /t 0 /d p:0:0");
            let prev = scheduler.pending();

            if dry_run {
                return Ok(NamespaceReceipt {
                    namespace: format!("system.power.{normalized}"),
                    verb: "run".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: prev.map(|p| serde_json::json!(p)),
                    current: Some(serde_json::json!({
                        "action": normalized,
                        "delay_secs": delay_secs,
                    })),
                    message: format!(
                        "Dry-run plan: would schedule Windows {verb_label} in {delay_secs}s via `{native_action}` (requires Administrator elevation; cancelable via `system.power.cancel`)."
                    ),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            if !elevated {
                return Err(S2Error::Adapter(format!(
                    "elevation required: Windows power action `{normalized}` requires an Administrator token; re-run from an elevated terminal or service"
                )));
            }

            let flag_owned = flag.to_owned();
            let scheduled = scheduler.schedule(
                normalized.clone(),
                delay_secs,
                native_action.clone(),
                move || {
                    if run_shutdown_exe(&[&flag_owned, "/t", "0", "/d", "p:0:0"]) {
                        Ok(())
                    } else {
                        Err(S2Error::Adapter(
                            "Windows rejected the power request".into(),
                        ))
                    }
                },
            )?;

            Ok(NamespaceReceipt {
                namespace: format!("system.power.{normalized}"),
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
                elapsed_ms: elapsed_ms(t0),
                previous: prev.map(|p| serde_json::json!(p)),
                current: Some(serde_json::json!(scheduled)),
                message: scheduler.description(&scheduled),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get power".into()),
            })
        }

        "suspend" => {
            if !ffi::is_pwr_suspend_allowed() {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: "system.power.suspend".into(),
                    host: HOST_LABEL.into(),
                    reason: "Windows reports S1-S3 suspend is not supported on this host (IsPwrSuspendAllowed returned false)".into(),
                    siblings: vec!["system.power.shutdown".into(), "system.power.reboot".into()],
                });
            }

            let native_action = "SetSuspendState(false, false, false)".to_owned();
            let prev = scheduler.pending();

            if dry_run {
                return Ok(NamespaceReceipt {
                    namespace: "system.power.suspend".into(),
                    verb: "run".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: false,
                    elapsed_ms: 0,
                    previous: prev.map(|p| serde_json::json!(p)),
                    current: Some(serde_json::json!({
                        "action": "suspend",
                        "delay_secs": delay_secs,
                    })),
                    message: format!(
                        "Dry-run plan: would suspend Windows host to RAM in {delay_secs}s via `{native_action}`."
                    ),
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            let scheduled =
                scheduler.schedule("suspend", delay_secs, native_action.clone(), move || {
                    if ffi::set_suspend_state(false, false, false) {
                        Ok(())
                    } else {
                        Err(S2Error::Adapter("Windows rejected suspend".into()))
                    }
                })?;

            Ok(NamespaceReceipt {
                namespace: "system.power.suspend".into(),
                verb: "run".into(),
                dry_run: false,
                outcome: if scheduler.waits_for_dispatch(delay_secs) {
                    "applied"
                } else {
                    "scheduled"
                }
                .into(),
                backend: POWER_BACKEND.into(),
                elevation_required: false,
                elapsed_ms: elapsed_ms(t0),
                previous: prev.map(|p| serde_json::json!(p)),
                current: Some(serde_json::json!(scheduled)),
                message: scheduler.description(&scheduled),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get power".into()),
            })
        }

        "cancel" => {
            let native_action = format!("{SHUTDOWN_EXE} /a");
            let pending = scheduler.pending();

            if dry_run {
                let message = if let Some(ref p) = pending {
                    format!(
                        "Dry-run plan: would cancel pending `{}` action and invoke `{native_action}`.",
                        p.action
                    )
                } else {
                    format!(
                        "Dry-run plan: no in-process pending S² power action; would invoke best-effort `{native_action}` (requires Administrator elevation)."
                    )
                };
                return Ok(NamespaceReceipt {
                    namespace: "system.power.cancel".into(),
                    verb: "run".into(),
                    dry_run: true,
                    outcome: "planned_dry_run".into(),
                    backend: POWER_BACKEND.into(),
                    elevation_required: true,
                    elapsed_ms: 0,
                    previous: pending.map(|p| serde_json::json!(p)),
                    current: Some(serde_json::json!({ "cancelled": true })),
                    message,
                    native_action: Some(native_action),
                    inspect_cmd: Some("s2 get power".into()),
                });
            }

            if !elevated {
                return Err(S2Error::Adapter(
                    "elevation required: Windows power action `cancel` requires an Administrator token; re-run from an elevated terminal or service".into(),
                ));
            }

            let cancelled_local = scheduler.cancel();
            let os_abort_ok = run_shutdown_exe(&["/a"]);

            let (outcome, message) = match (&cancelled_local, os_abort_ok) {
                (Some(prev), _) => (
                    "applied",
                    format!(
                        "Cancelled pending S² `{}` power action (and issued best-effort `shutdown.exe /a`).",
                        prev.action
                    ),
                ),
                (None, true) => (
                    "applied",
                    "Aborted active Windows OS shutdown countdown via `shutdown.exe /a`.".into(),
                ),
                (None, false) => (
                    "no_op",
                    "No pending S² or OS shutdown action to cancel.".into(),
                ),
            };

            Ok(NamespaceReceipt {
                namespace: "system.power.cancel".into(),
                verb: "run".into(),
                dry_run: false,
                outcome: outcome.into(),
                backend: POWER_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: elapsed_ms(t0),
                previous: cancelled_local.map(|p| serde_json::json!(p)),
                current: Some(serde_json::json!({ "pending_action": serde_json::Value::Null })),
                message,
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get power".into()),
            })
        }

        other => Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.power.{other}"),
            host: HOST_LABEL.into(),
            reason: format!("unsupported power action `{other}` on Windows"),
            siblings: vec![
                "system.power.reboot".into(),
                "system.power.shutdown".into(),
                "system.power.suspend".into(),
                "system.power.cancel".into(),
            ],
        }),
    }
}

fn run_shutdown_exe(args: &[&str]) -> bool {
    run_bounded_command(SHUTDOWN_EXE, args, SUBPROCESS_TIMEOUT)
}

pub fn power_inhibitors() -> Option<Vec<s2_spec::PowerInhibitor>> {
    parse_requests(&crate::packages::power_output(
        "powercfg.exe",
        &["/requests"],
    )?)
}

fn parse_requests(text: &str) -> Option<Vec<s2_spec::PowerInhibitor>> {
    let mut rows = Vec::new();
    let mut section = None;
    let mut system_seen = false;
    let mut system_answer = false;
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(header) = line.strip_suffix(':') {
            section = match header {
                "SYSTEM" => {
                    system_seen = true;
                    Some("idle_sleep")
                }
                "AWAYMODE" => Some("away_mode"),
                "DISPLAY" => Some("display"),
                "EXECUTION" => Some("execution"),
                "PERFBOOST" => Some("performance"),
                "ACTIVELOCKSCREEN" => Some("lock_screen"),
                _ => None,
            };
            continue;
        }
        let Some(scope) = section else { continue };
        if line == "None." || line == "None" {
            system_answer |= scope == "idle_sleep";
            continue;
        }
        let Some((kind, _)) = line.strip_prefix('[').and_then(|s| s.split_once(']')) else {
            continue;
        };
        let holder = match kind {
            "PROCESS" => "process",
            "DRIVER" => "driver",
            "SERVICE" => "service",
            _ => "other",
        };
        system_answer |= scope == "idle_sleep";
        rows.push(s2_spec::PowerInhibitor::new(
            scope, "request", holder, "powercfg",
        ));
    }
    (system_seen && system_answer).then_some(rows)
}

pub fn power_history() -> Option<Vec<s2_spec::PowerEvent>> {
    let xml = crate::packages::power_output(
        "wevtutil.exe",
        &[
            "qe",
            "System",
            "/q:*[System[(Provider[@Name='Microsoft-Windows-Kernel-General'] and (EventID=12 or EventID=13)) or (Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or (Provider[@Name='User32'] and EventID=1074)]]",
            "/c:16",
            "/rd:true",
            "/f:xml",
            "/e:events",
        ],
    )?;
    let rows: Vec<_> = xml
        .split("<System>")
        .skip(1)
        .filter_map(event_row)
        .take(16)
        .collect();
    (!rows.is_empty()).then_some(rows)
}

// Only take the system header. EventData may contain usernames, paths or comments.
fn event_row(xml: &str) -> Option<s2_spec::PowerEvent> {
    let header = xml.split_once("</System>")?.0;
    let id = header
        .split_once("<EventID")?
        .1
        .split_once('>')?
        .1
        .split_once("</EventID>")?
        .0;
    let (event, evidence) = match id {
        "12" => ("boot", "kernel_general_12"),
        "13" => ("shutdown_started", "kernel_general_13"),
        "41" => ("unexpected_restart", "kernel_power_41"),
        "1074" => ("shutdown_requested", "user32_1074"),
        _ => return None,
    };
    let attr = header.split_once("<TimeCreated SystemTime=")?.1;
    let quote = attr.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let at = attr[1..].split_once(quote)?.0;
    if !(20..=32).contains(&at.len())
        || !at.ends_with('Z')
        || !at
            .bytes()
            .all(|b| b.is_ascii_digit() || b"-T:.Z".contains(&b))
    {
        return None;
    }
    Some(s2_spec::PowerEvent::new(
        event,
        at,
        evidence,
        "windows/system",
    ))
}

#[test]
fn requests_redact_paths_and_handle_unknown_output() {
    let rows = parse_requests(
        "DISPLAY:\nNone.\nSYSTEM:\n[PROCESS] private.exe\nPlaying audio\nAWAYMODE:\nNone.",
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].holder, "process");
    assert_eq!(rows[0].scope, "idle_sleep");
    assert!(parse_requests("access denied").is_none());
    assert!(parse_requests("SYSTEM:\nNone.").unwrap().is_empty());
}
#[test]
fn windows_history_uses_system_header_only() {
    let row=event_row("<EventID Qualifiers='32768'>1074</EventID><TimeCreated SystemTime='2026-01-01T03:20:00.000Z'/></System><EventData>private</EventData>").unwrap();
    assert_eq!(row.event, "shutdown_requested");
    assert!(event_row("malformed").is_none());
}

impl PowerAdapter for WindowsAdapter {
    fn thermal_readings(&self) -> Vec<s2_spec::ThermalReading> {
        thermal::thermal()
    }

    fn power_snapshot(
        &self,
    ) -> Result<
        (
            s2_spec::PowerTelemetry,
            Option<Vec<s2_spec::BatteryReading>>,
        ),
        S2Error,
    > {
        Ok(battery::snapshot())
    }

    fn batteries(&self) -> Option<Vec<s2_spec::BatteryReading>> {
        battery::batteries()
    }

    fn power_telemetry(&self) -> Result<Vec<s2_spec::PowerTelemetry>, S2Error> {
        Ok(vec![battery::power()])
    }

    fn diagnostics(&self) -> Result<Vec<s2_spec::DiagnosticReading>, S2Error> {
        Ok(diagnostics::diagnostics())
    }

    fn power_inhibitors(&self) -> Result<Vec<s2_spec::PowerInhibitor>, S2Error> {
        power_inhibitors().ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: "system.power.inhibitors".into(), host: self.info().adapter_id,
            reason: "The OS source is unavailable, access is restricted, or its output was not recognized".into(),
            siblings: vec!["system.power.telemetry".into()],
        })
    }

    fn power_history(&self) -> Result<Vec<s2_spec::PowerEvent>, S2Error> {
        power_history().ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: "system.power.history".into(), host: self.info().adapter_id,
            reason: "The OS source is unavailable, access is restricted, or its output was not recognized".into(),
            siblings: vec!["system.power.telemetry".into()],
        })
    }

    fn power_status(&self) -> Result<PowerStatus, S2Error> {
        Ok(read_power_status(&self.power_scheduler))
    }

    fn power_policy(
        &self,
        request: s2_engine::power_policy::Request,
    ) -> Result<s2_spec::context::power::PowerPolicyReport, S2Error> {
        policy::execute(request)
    }

    fn power_action(
        &self,
        action: &str,
        delay_secs: u64,
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let elevated = identity::is_process_token_elevated();
        execute_power_action(elevated, &self.power_scheduler, action, delay_secs, dry_run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{session::*, substrate::*};

    #[test]
    fn unit_ipv4_subnet_broadcast_handles_common_and_edge_prefixes() {
        assert_eq!(
            ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 42), 24),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            ipv4_subnet_broadcast(Ipv4Addr::new(10, 20, 30, 40), 16),
            Some(Ipv4Addr::new(10, 20, 255, 255))
        );
        assert_eq!(
            ipv4_subnet_broadcast(Ipv4Addr::new(172, 16, 5, 10), 20),
            Some(Ipv4Addr::new(172, 16, 15, 255))
        );
        assert_eq!(
            ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 5), 32),
            Some(Ipv4Addr::new(192, 168, 1, 5))
        );
        assert_eq!(
            ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 5), 0),
            Some(Ipv4Addr::BROADCAST)
        );
        assert_eq!(
            ipv4_subnet_broadcast(Ipv4Addr::new(192, 168, 1, 5), 33),
            None
        );
    }

    #[test]
    fn unit_pending_rename_reason_detects_staged_rename_case_insensitively() {
        assert_eq!(
            pending_rename_reason(Some("NODE-01"), Some("node-01")),
            None
        );
        assert_eq!(
            pending_rename_reason(Some("OLD-HOST"), Some("NEW-HOST")),
            Some("Pending host rename: OLD-HOST → NEW-HOST".into())
        );
        assert_eq!(pending_rename_reason(None, Some("NEW-HOST")), None);
        assert_eq!(pending_rename_reason(Some("OLD-HOST"), Some("   ")), None);
    }

    #[test]
    fn unit_format_mac_if_valid_rejects_invalid_and_formats_lowercase() {
        assert_eq!(
            format_mac_if_valid(&[0xAA, 0xBB, 0xCC, 0x11, 0x22, 0x33]),
            Some("aa:bb:cc:11:22:33".into())
        );
        assert_eq!(format_mac_if_valid(&[0; 6]), None);
        assert_eq!(format_mac_if_valid(&[0xFF; 6]), None);
        assert_eq!(format_mac_if_valid(&[0xAA, 0xBB]), None);
    }

    #[test]
    fn live_read_power_status_and_dry_run_plans_are_non_destructive() {
        let scheduler = PowerActionScheduler::new();
        let status = read_power_status(&scheduler);

        assert_eq!(status.reboot_required, !status.reboot_reasons.is_empty());
        assert!(status.pending_action.is_none());
        for nic in &status.wol_nics {
            assert!(!nic.interface.is_empty());
            assert!(
                s2_spec::parse_mac_address(&nic.mac).is_ok(),
                "invalid MAC reported by GetAdaptersAddresses: {}",
                nic.mac
            );
            if let Some(ref bcast) = nic.ipv4_broadcast {
                assert!(
                    bcast.parse::<Ipv4Addr>().is_ok(),
                    "invalid ipv4_broadcast `{bcast}` for {}",
                    nic.interface
                );
            }
        }

        // Dry-run power actions must never mutate host power state or schedule timers.
        let reboot_plan = execute_power_action(false, &scheduler, "reboot", 5, true)
            .expect("dry-run reboot plan");
        assert!(reboot_plan.dry_run);
        assert_eq!(reboot_plan.outcome, "planned_dry_run");
        assert!(reboot_plan.elevation_required);
        assert!(scheduler.pending().is_none());

        let cancel_plan = execute_power_action(false, &scheduler, "cancel", 0, true)
            .expect("dry-run cancel plan");
        assert!(cancel_plan.dry_run);
        assert_eq!(cancel_plan.outcome, "planned_dry_run");

        // Non-elevated live reboot must fail upfront before scheduling anything.
        let err = execute_power_action(false, &scheduler, "reboot", 5, false)
            .expect_err("non-elevated live reboot must be rejected");
        assert!(err.to_string().to_ascii_lowercase().contains("elevation"));
        assert!(scheduler.pending().is_none());
    }

    #[test]
    fn live_read_session_overview_and_substrate_supervisor_smoke() {
        let overview = read_session_overview();
        assert_eq!(
            overview.lock_supported,
            overview.active_count > 0 && crate::session::interactive_session()
        );
        for s in &overview.sessions {
            assert!(!s.id.is_empty());
            assert!(!s.user.is_empty());
            assert!(!s.session_type.is_empty());
        }
        if overview.lock_supported {
            let plan = execute_session_lock(true).expect("dry-run session lock");
            assert!(plan.dry_run);
            assert_eq!(plan.outcome, "planned_dry_run");
        }

        let (supervisor, restart_supported) = detect_substrate_supervisor();
        assert!(!supervisor.is_empty());
        if restart_supported {
            let plan = execute_substrate_restart(false, true).expect("dry-run substrate restart");
            assert!(plan.dry_run);
            assert_eq!(plan.outcome, "planned_dry_run");
        } else {
            let err = execute_substrate_restart(true, true)
                .expect_err("foreground mode should report CapabilityUnavailable");
            assert!(matches!(err, S2Error::CapabilityUnavailable { .. }));
        }
    }

    #[test]
    fn live_windows_adapter_operator_capabilities_and_engine_smoke() {
        use s2_engine::{MetaAdapter, PowerAdapter, RuntimeAdapter};
        let adapter = crate::WindowsAdapter::new();
        let caps = adapter.namespace_capabilities();
        for expected in [
            "system.power",
            "system.power.reboot_required",
            "system.power.wake_on_lan.inventory",
            "system.power.reboot",
            "system.power.shutdown",
            "system.power.cancel",
            "system.power.wake",
            "system.session",
            "system.session.uptime",
            "system.substrate",
            "system.substrate.uptime",
        ] {
            assert!(
                caps.iter().any(|c| c.namespace == expected),
                "missing operator capability descriptor `{expected}`"
            );
        }

        let power = adapter.power_status().expect("adapter.power_status");
        assert!(power.pending_action.is_none());

        let session = adapter
            .session_overview()
            .expect("adapter.session_overview");
        assert_eq!(
            session.lock_supported,
            session.active_count > 0 && crate::session::interactive_session()
        );

        let (sup, _) = adapter.substrate_supervisor();
        assert!(!sup.is_empty());

        let engine =
            s2_engine::S2Engine::isolated(std::sync::Arc::new(crate::WindowsAdapter::new()));
        assert!(matches!(
            engine.execute_str("get power").expect("get power"),
            s2_engine::S2Response::NamespaceRead(_)
        ));
        assert!(matches!(
            engine.execute_str("get session").expect("get session"),
            s2_engine::S2Response::NamespaceRead(_)
        ));
        assert!(matches!(
            engine.execute_str("get substrate").expect("get substrate"),
            s2_engine::S2Response::NamespaceRead(_)
        ));
        assert!(matches!(
            engine
                .execute_str("run power.reboot delay=5s --dry-run")
                .expect("dry-run power.reboot"),
            s2_engine::S2Response::NamespaceReceipt(r) if r.dry_run && r.outcome == "planned_dry_run"
        ));
    }
}
