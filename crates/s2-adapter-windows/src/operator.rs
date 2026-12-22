//! Native Windows Slice 1 operator capabilities:
//! - `system.power.*` (reboot-required registry indicators, WoL NIC inventory via IP Helper,
//!   suspend readiness, cancellable receipt-safe reboot/shutdown/suspend/cancel).
//! - `system.session.*` (active WTS interactive sessions, exact logon-based `session.uptime`,
//!   workstation lock via `LockWorkStation`).
//! - `system.substrate.*` (`S2Daemon` Scheduled Task supervisor detection and receipt-safe
//!   detached restart).
//!
//! All `unsafe` Win32 FFI calls are strictly isolated inside `mod ffi`; everything outside
//! `mod ffi` is 100% safe Rust.

use crate::win32_util::read_reg_string;
use s2_engine::{PowerActionScheduler, S2Error};
use s2_spec::{
    NamespaceReceipt, PowerStatus, SessionEntry, SessionOverview, format_mac_address,
};
use std::io::Read;
use std::net::Ipv4Addr;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

pub const POWER_BACKEND: &str = "windows/win32-power+iphelper";
pub const SESSION_BACKEND: &str = "windows/win32-wts";
pub const SUBSTRATE_BACKEND: &str = "windows/schtasks";

const HOST_LABEL: &str = "windows";
const SHUTDOWN_EXE: &str = r"C:\Windows\System32\shutdown.exe";
const SCHEDULED_TASK_NAME: &str = "S2Daemon";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(3);

/// 100-nanosecond intervals between Windows FILETIME epoch (`1601-01-01T00:00:00Z`)
/// and Unix epoch (`1970-01-01T00:00:00Z`).
const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
const FILETIME_TICKS_PER_MS: u64 = 10_000;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

fn elapsed_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis().min(u64::MAX as u128) as u64
}

// ============================================================================
// Pure-Rust Safe Helpers
// ============================================================================

/// Converts a 64-bit Windows `FILETIME` (100ns ticks since `1601-01-01T00:00:00Z`)
/// into Unix epoch milliseconds (`1970-01-01T00:00:00Z`).
///
/// Returns `None` for zero, negative, or pre-1970 timestamps.
pub(crate) fn filetime_to_unix_ms(filetime_100ns: i64) -> Option<u64> {
    if filetime_100ns <= 0 {
        return None;
    }
    let ticks = u64::try_from(filetime_100ns).ok()?;
    let unix_ticks = ticks.checked_sub(FILETIME_UNIX_EPOCH_TICKS)?;
    Some(unix_ticks / FILETIME_TICKS_PER_MS)
}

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
                    let _ = run_shutdown_exe(&[&flag_owned, "/t", "0", "/d", "p:0:0"]);
                },
            );

            Ok(NamespaceReceipt {
                namespace: format!("system.power.{normalized}"),
                verb: "run".into(),
                dry_run: false,
                outcome: "applied".into(),
                backend: POWER_BACKEND.into(),
                elevation_required: true,
                elapsed_ms: elapsed_ms(t0),
                previous: prev.map(|p| serde_json::json!(p)),
                current: Some(serde_json::json!(scheduled)),
                message: format!(
                    "Scheduled Windows {verb_label} in {delay_secs}s (cancelable via `s2 run power.cancel`)."
                ),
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
                    let _ = ffi::set_suspend_state(false, false, false);
                });

            Ok(NamespaceReceipt {
                namespace: "system.power.suspend".into(),
                verb: "run".into(),
                dry_run: false,
                outcome: "applied".into(),
                backend: POWER_BACKEND.into(),
                elevation_required: false,
                elapsed_ms: elapsed_ms(t0),
                previous: prev.map(|p| serde_json::json!(p)),
                current: Some(serde_json::json!(scheduled)),
                message: format!(
                    "Scheduled Windows host suspend in {delay_secs}s (cancelable via `s2 run power.cancel`)."
                ),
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

// ============================================================================
// Session (`system.session.*`)
// ============================================================================

/// Reads active Windows interactive and remote user sessions via WTS APIs,
/// computing exact `session.uptime` from each session's `LogonTime` FILETIME.
pub fn read_session_overview() -> SessionOverview {
    let now_ms = now_epoch_ms();
    let raw_sessions = ffi::enumerate_wts_sessions();
    let mut sessions = Vec::with_capacity(raw_sessions.len());

    for raw in raw_sessions {
        let user = raw.user.trim().to_owned();
        if user.is_empty() {
            continue;
        }
        let started_at_ms = raw.logon_filetime.and_then(filetime_to_unix_ms);
        let uptime_secs = started_at_ms
            .map(|start| now_ms.saturating_sub(start) / 1000)
            .unwrap_or(0);

        let (session_type, remote, seat) = match raw.client_protocol_type {
            0 => ("console".to_owned(), false, Some("console".to_owned())),
            1 => ("ica".to_owned(), true, None),
            2 => ("rdp".to_owned(), true, None),
            _ => ("remote".to_owned(), true, None),
        };

        let tty = if raw.win_station_name.trim().is_empty() {
            None
        } else {
            Some(raw.win_station_name)
        };

        sessions.push(SessionEntry {
            id: raw.session_id.to_string(),
            user,
            session_type,
            seat,
            tty,
            state: raw.state,
            uptime_secs,
            started_at_ms,
            locked: None,
            remote,
        });
    }

    let active_count = sessions.iter().filter(|s| s.state == "active").count();

    // Prefer the active local console session, then any active session, then any connected session.
    let primary = sessions
        .iter()
        .find(|s| s.state == "active" && !s.remote)
        .or_else(|| sessions.iter().find(|s| s.state == "active"))
        .or_else(|| sessions.iter().find(|s| s.state == "connected"));

    SessionOverview {
        active_count,
        primary_user: primary.map(|s| s.user.clone()),
        uptime_secs: primary.map(|s| s.uptime_secs),
        started_at_ms: primary.and_then(|s| s.started_at_ms),
        locked: primary.and_then(|s| s.locked),
        lock_supported: active_count > 0,
        sessions,
    }
}

/// Locks the active interactive Windows workstation session via Win32 `LockWorkStation()`.
pub fn execute_session_lock(dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let overview = read_session_overview();
    if !overview.lock_supported {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: HOST_LABEL.into(),
            reason: "no active interactive user session available to lock".into(),
            siblings: vec!["system.session".into()],
        });
    }

    let user_label = overview
        .primary_user
        .as_deref()
        .unwrap_or("active interactive user");
    let native_action = "LockWorkStation()".to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: SESSION_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: Some(serde_json::json!({
                "user": user_label,
                "active_count": overview.active_count,
            })),
            current: Some(serde_json::json!({ "locked": true })),
            message: format!(
                "Dry-run plan: would lock active Windows workstation session for `{user_label}` via `{native_action}`."
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get session".into()),
        });
    }

    ffi::lock_workstation()?;

    Ok(NamespaceReceipt {
        namespace: "system.session.lock".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: SESSION_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!({
            "user": user_label,
            "active_count": overview.active_count,
        })),
        current: Some(serde_json::json!({ "locked": true })),
        message: format!("Locked active Windows workstation session for `{user_label}`."),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get session".into()),
    })
}

// ============================================================================
// Substrate (`system.substrate.*`)
// ============================================================================

/// Detects whether the `S2Daemon` Windows Scheduled Task is registered to supervise S².
pub fn detect_substrate_supervisor() -> (String, bool) {
    if run_bounded_command(
        "schtasks",
        &["/Query", "/TN", SCHEDULED_TASK_NAME],
        SUBPROCESS_TIMEOUT,
    ) {
        ("windows-schtasks (S2Daemon)".into(), true)
    } else {
        ("foreground".into(), false)
    }
}

/// Restarts the S² substrate daemon via the `S2Daemon` Windows Scheduled Task, spawning a
/// detached helper so the HTTP `200 OK` receipt flushes cleanly before termination.
pub fn execute_substrate_restart(
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let (supervisor, supported) = detect_substrate_supervisor();
    if !supported {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: HOST_LABEL.into(),
            reason: "S² is running in foreground mode without the `S2Daemon` Windows Scheduled Task supervisor".into(),
            siblings: vec!["system.substrate".into()],
        });
    }

    let self_pid = std::process::id();
    let cmd_script = format!(
        "timeout /T 1 /NOBREAK >NUL & taskkill /F /PID {self_pid} >NUL 2>&1 & schtasks /Run /TN {SCHEDULED_TASK_NAME} >NUL 2>&1"
    );
    let native_action = format!("cmd.exe /C {cmd_script}");

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: SUBSTRATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(serde_json::json!({ "pid": self_pid, "supervisor": supervisor })),
            current: Some(serde_json::json!({ "supervisor": supervisor, "restarting": true })),
            message: format!(
                "Dry-run plan: would restart S² substrate (PID {self_pid}) via `{supervisor}` after a 1s receipt flush delay."
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get substrate".into()),
        });
    }

    if !elevated {
        return Err(S2Error::Adapter(
            "elevation required: restarting the `S2Daemon` Scheduled Task requires an Administrator token; re-run from an elevated terminal or service".into(),
        ));
    }

    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/C", &cmd_script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);

    cmd.spawn().map_err(|e| {
        S2Error::Adapter(format!(
            "failed to spawn detached restart helper for `{SCHEDULED_TASK_NAME}`: {e}"
        ))
    })?;

    Ok(NamespaceReceipt {
        namespace: "system.substrate.restart".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: SUBSTRATE_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!({ "pid": self_pid, "supervisor": supervisor })),
        current: Some(serde_json::json!({ "supervisor": supervisor, "restarting": true })),
        message: format!(
            "Scheduled detached S² substrate restart (PID {self_pid}) via `{supervisor}` in 1s."
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get substrate".into()),
    })
}

// ============================================================================
// Safe Subprocess Helpers (`CREATE_NO_WINDOW`, bounded timeout)
// ============================================================================

fn run_shutdown_exe(args: &[&str]) -> bool {
    run_bounded_command(SHUTDOWN_EXE, args, SUBPROCESS_TIMEOUT)
}

fn run_bounded_command(program: &str, args: &[&str], timeout: Duration) -> bool {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let Ok(mut child) = cmd.spawn() else {
        return false;
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
    });

    let deadline = Instant::now() + timeout;
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };

    let _ = stdout_handle.join();
    let _ = stderr_handle.join();
    success
}

// ============================================================================
// Isolated Win32 FFI Helpers (`unsafe` confined strictly to this module)
// ============================================================================

struct RawWtsSession {
    session_id: u32,
    win_station_name: String,
    state: String,
    user: String,
    client_protocol_type: u16,
    logon_filetime: Option<i64>,
}

mod ffi {
    use super::{RawWtsSession, format_mac_if_valid, ipv4_subnet_broadcast};
    use crate::win32_util::{OwnedRegKey, from_pwstr, to_wide};
    use s2_engine::S2Error;
    use s2_spec::WolNicInfo;
    use std::ffi::c_void;
    use std::net::Ipv4Addr;
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN};
    use windows::Win32::System::Power::{IsPwrSuspendAllowed, SetSuspendState};
    use windows::Win32::System::Registry::{HKEY, KEY_READ, RegOpenKeyExW};
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW, WTSActive, WTSClientProtocolType,
        WTSConnected, WTSDisconnected, WTSEnumerateSessionsW, WTSFreeMemory, WTSINFOW, WTSIdle,
        WTSQuerySessionInformationW, WTSSessionInfo, WTSUserName,
    };
    use windows::Win32::System::Shutdown::LockWorkStation;
    use windows::core::{PCWSTR, PWSTR};

    struct OwnedWtsMemory(*mut c_void);

    impl Drop for OwnedWtsMemory {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by a Win32 WTS* API (`WTSEnumerateSessionsW`
                // or `WTSQuerySessionInformationW`) and has not yet been freed.
                unsafe {
                    WTSFreeMemory(self.0);
                }
            }
        }
    }

    pub(super) fn reg_key_exists(root: HKEY, subkey: &str) -> bool {
        let subkey_w = to_wide(subkey);
        let mut hkey = HKEY::default();
        // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened handle.
        let status = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
        };
        if status.is_ok() {
            let _guard = OwnedRegKey(hkey);
            true
        } else {
            false
        }
    }

    pub(super) fn is_pwr_suspend_allowed() -> bool {
        // SAFETY: `IsPwrSuspendAllowed` takes no arguments and has no preconditions.
        unsafe { IsPwrSuspendAllowed() }
    }

    pub(super) fn set_suspend_state(hibernate: bool, force: bool, disable_wake: bool) -> bool {
        // SAFETY: `SetSuspendState` takes three plain boolean parameters.
        unsafe { SetSuspendState(hibernate, force, disable_wake) }
    }

    pub(super) fn lock_workstation() -> Result<(), S2Error> {
        // SAFETY: `LockWorkStation` takes no arguments and safely locks the interactive desktop.
        unsafe { LockWorkStation() }
            .map_err(|e| S2Error::Adapter(format!("LockWorkStation failed: {e}")))
    }

    pub(super) fn enumerate_wol_nics() -> Vec<WolNicInfo> {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 16 * 1024;
        let mut buf: Vec<u8> = Vec::new();

        let mut ok = false;
        for _ in 0..4 {
            buf.resize(size as usize, 0);
            // SAFETY: `buf` has length `size`; `GetAdaptersAddresses` writes at most `size` bytes
            // or returns `ERROR_BUFFER_OVERFLOW` with the required byte count in `size`.
            let ret = unsafe {
                GetAdaptersAddresses(
                    u32::from(AF_UNSPEC.0),
                    flags,
                    None,
                    Some(buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                    &mut size,
                )
            };
            if ret == NO_ERROR.0 {
                ok = true;
                break;
            }
            if ret != ERROR_BUFFER_OVERFLOW.0 || size == 0 {
                return Vec::new();
            }
        }
        if !ok {
            return Vec::new();
        }

        // `(priority_tuple, WolNicInfo)` so active wired LAN NICs sort before idle/Wi-Fi adapters.
        let mut ranked: Vec<((u8, u8, u8), WolNicInfo)> = Vec::new();
        let mut cur: *const IP_ADAPTER_ADDRESSES_LH = buf.as_ptr().cast();

        while !cur.is_null() {
            // SAFETY: `cur` walks the valid linked list inside `buf` populated by `GetAdaptersAddresses`.
            let adapter = unsafe { &*cur };
            cur = adapter.Next;

            if adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK || adapter.IfType == IF_TYPE_TUNNEL {
                continue;
            }

            let phys_len = adapter.PhysicalAddressLength as usize;
            if phys_len != 6 || phys_len > adapter.PhysicalAddress.len() {
                continue;
            }
            let Some(mac) = format_mac_if_valid(&adapter.PhysicalAddress[..6]) else {
                continue;
            };

            // SAFETY: `FriendlyName` and `Description` are valid NUL-terminated UTF-16 pointers
            // (or null) owned by `buf`.
            let friendly = unsafe { from_pwstr(adapter.FriendlyName) };
            let desc = unsafe { from_pwstr(adapter.Description) };
            let interface = if !friendly.trim().is_empty() {
                friendly.trim().to_owned()
            } else if !desc.trim().is_empty() {
                desc.trim().to_owned()
            } else {
                continue;
            };

            // Extract directed IPv4 subnet broadcast from unicast IPv4 + OnLinkPrefixLength.
            let mut best_broadcast: Option<String> = None;
            let mut fallback_broadcast: Option<String> = None;
            let mut ucur = adapter.FirstUnicastAddress;
            while !ucur.is_null() {
                // SAFETY: `ucur` walks the valid unicast linked list inside `buf`.
                let uni = unsafe { &*ucur };
                ucur = uni.Next;

                let sa = uni.Address.lpSockaddr;
                if sa.is_null() {
                    continue;
                }
                // SAFETY: `sa` points to a valid `SOCKADDR` populated by IP Helper.
                let family = unsafe { (*sa).sa_family };
                if family == AF_INET {
                    // SAFETY: `sa_family == AF_INET` guarantees `sa` points to a valid `SOCKADDR_IN`.
                    let sin = unsafe { &*(sa.cast::<SOCKADDR_IN>()) };
                    // SAFETY: `S_un.S_addr` is a 4-byte IPv4 address in network byte order.
                    let raw_addr = unsafe { sin.sin_addr.S_un.S_addr };
                    let ipv4 = Ipv4Addr::from(raw_addr.to_ne_bytes());
                    if ipv4.is_loopback() || ipv4.is_unspecified() {
                        continue;
                    }
                    if let Some(bcast) = ipv4_subnet_broadcast(ipv4, uni.OnLinkPrefixLength) {
                        if ipv4.is_link_local() {
                            if fallback_broadcast.is_none() {
                                fallback_broadcast = Some(bcast.to_string());
                            }
                        } else if best_broadcast.is_none() {
                            best_broadcast = Some(bcast.to_string());
                        }
                    }
                }
            }

            let ipv4_broadcast = best_broadcast.or(fallback_broadcast);
            let is_up = adapter.OperStatus == IfOperStatusUp;
            let is_wired = adapter.IfType == IF_TYPE_ETHERNET_CSMACD;
            let rank = (
                u8::from(!is_up),
                u8::from(ipv4_broadcast.is_none()),
                u8::from(!is_wired),
            );

            let detail = if desc.trim().is_empty() {
                Some(if is_up { "up".into() } else { "down".into() })
            } else {
                Some(format!(
                    "{} ({})",
                    desc.trim(),
                    if is_up { "up" } else { "down" }
                ))
            };

            ranked.push((
                rank,
                WolNicInfo {
                    interface,
                    mac,
                    ipv4_broadcast,
                    wol_capable: None,
                    wol_enabled: None,
                    detail,
                },
            ));
        }

        ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.interface.cmp(&b.1.interface))
        });
        ranked.into_iter().map(|(_, nic)| nic).collect()
    }

    pub(super) fn enumerate_wts_sessions() -> Vec<RawWtsSession> {
        let mut p_sessions: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut count: u32 = 0;

        // SAFETY: `WTS_CURRENT_SERVER_HANDLE` queries the local host; on success `p_sessions`
        // points to `count` contiguous `WTS_SESSION_INFOW` entries freed via `WTSFreeMemory`.
        let res = unsafe {
            WTSEnumerateSessionsW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                0,
                1,
                &mut p_sessions,
                &mut count,
            )
        };
        if res.is_err() || p_sessions.is_null() || count == 0 {
            return Vec::new();
        }
        let _guard = OwnedWtsMemory(p_sessions.cast());

        // SAFETY: `p_sessions` is valid for `count` elements until `_guard` drops.
        let entries = unsafe { std::slice::from_raw_parts(p_sessions, count as usize) };
        let mut out = Vec::new();

        for entry in entries {
            let sid = entry.SessionId;
            // Session 0 is the non-interactive Windows Services session.
            if sid == 0 {
                continue;
            }
            let Some(user) = query_wts_string(sid, WTSUserName) else {
                continue;
            };
            if user.trim().is_empty() {
                continue;
            }

            // SAFETY: `pWinStationName` is a valid NUL-terminated UTF-16 string or null.
            let win_station_name = unsafe { from_pwstr(entry.pWinStationName) };
            let state = match entry.State {
                s if s == WTSActive => "active",
                s if s == WTSConnected => "connected",
                s if s == WTSDisconnected => "disconnected",
                s if s == WTSIdle => "idle",
                _ => "other",
            }
            .to_owned();

            let client_protocol_type = query_wts_u16(sid, WTSClientProtocolType).unwrap_or(0);
            let logon_filetime = query_wts_logon_filetime(sid);

            out.push(RawWtsSession {
                session_id: sid,
                win_station_name,
                state,
                user,
                client_protocol_type,
                logon_filetime,
            });
        }

        out
    }

    fn query_wts_string(
        session_id: u32,
        info_class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
    ) -> Option<String> {
        let mut p_buf = PWSTR::null();
        let mut bytes: u32 = 0;
        // SAFETY: `p_buf` receives a WTS-allocated UTF-16 string buffer freed via `OwnedWtsMemory`.
        let res = unsafe {
            WTSQuerySessionInformationW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                session_id,
                info_class,
                &mut p_buf,
                &mut bytes,
            )
        };
        if res.is_err() || p_buf.is_null() {
            return None;
        }
        let _guard = OwnedWtsMemory(p_buf.0.cast());
        // SAFETY: `p_buf` is a valid NUL-terminated UTF-16 string for `WTSUserName`.
        Some(unsafe { from_pwstr(p_buf) })
    }

    fn query_wts_u16(
        session_id: u32,
        info_class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
    ) -> Option<u16> {
        let mut p_buf = PWSTR::null();
        let mut bytes: u32 = 0;
        // SAFETY: `p_buf` receives a WTS-allocated buffer freed via `OwnedWtsMemory`.
        let res = unsafe {
            WTSQuerySessionInformationW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                session_id,
                info_class,
                &mut p_buf,
                &mut bytes,
            )
        };
        if res.is_err() || p_buf.is_null() || (bytes as usize) < std::mem::size_of::<u16>() {
            return None;
        }
        let _guard = OwnedWtsMemory(p_buf.0.cast());
        // SAFETY: `bytes >= size_of::<u16>()` and `p_buf` is non-null; `read_unaligned` is safe.
        Some(unsafe { std::ptr::read_unaligned(p_buf.0.cast::<u16>()) })
    }

    fn query_wts_logon_filetime(session_id: u32) -> Option<i64> {
        let mut p_buf = PWSTR::null();
        let mut bytes: u32 = 0;
        // SAFETY: `p_buf` receives a WTS-allocated `WTSINFOW` buffer freed via `OwnedWtsMemory`.
        let res = unsafe {
            WTSQuerySessionInformationW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                session_id,
                WTSSessionInfo,
                &mut p_buf,
                &mut bytes,
            )
        };
        if res.is_err() || p_buf.is_null() || (bytes as usize) < std::mem::size_of::<WTSINFOW>() {
            return None;
        }
        let _guard = OwnedWtsMemory(p_buf.0.cast());
        // SAFETY: `bytes >= size_of::<WTSINFOW>()` and `p_buf` is valid for the duration of `_guard`.
        let info = unsafe { std::ptr::read_unaligned(p_buf.0.cast::<WTSINFOW>()) };
        (info.LogonTime > 0).then_some(info.LogonTime)
    }
}

// ============================================================================
// Unit & Live Non-Destructive Smoke Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_filetime_to_unix_ms_converts_and_validates_bounds() {
        // Exact Unix epoch (1970-01-01T00:00:00Z).
        assert_eq!(filetime_to_unix_ms(116_444_736_000_000_000), Some(0));

        // 2024-01-01T00:00:00Z == 1_704_067_200_000 ms since Unix epoch.
        let ft_2024 = 116_444_736_000_000_000_i64 + 1_704_067_200_000_i64 * 10_000;
        assert_eq!(filetime_to_unix_ms(ft_2024), Some(1_704_067_200_000));

        // Sub-millisecond truncation.
        assert_eq!(
            filetime_to_unix_ms(116_444_736_000_019_999),
            Some(1)
        );

        // Zero, negative, and pre-1970 timestamps return None.
        assert_eq!(filetime_to_unix_ms(0), None);
        assert_eq!(filetime_to_unix_ms(-1), None);
        assert_eq!(filetime_to_unix_ms(116_444_735_999_999_999), None);
    }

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
        assert_eq!(overview.lock_supported, overview.active_count > 0);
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
        use s2_engine::PlatformAdapter;
        let adapter = crate::WindowsAdapter::new();
        let caps = adapter.namespace_capabilities();
        for expected in [
            "system.power",
            "system.power.reboot_required",
            "system.power.wol",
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

        let session = adapter.session_overview().expect("adapter.session_overview");
        assert_eq!(session.lock_supported, session.active_count > 0);

        let (sup, _) = adapter.substrate_supervisor();
        assert!(!sup.is_empty());

        let engine = s2_engine::S2Engine::new(std::sync::Arc::new(crate::WindowsAdapter::new()));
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
