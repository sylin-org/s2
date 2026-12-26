//! Native Linux operator lifecycle capabilities (`#![forbid(unsafe_code)]`):
//! - `system.power.*` (reboot-required diagnostics, suspend readiness, WoL NIC inventory, scheduled reboot/shutdown/suspend/cancel)
//! - `system.session.*` (`loginctl` on systemd + `who -u` fallback on OpenRC/runit, `session.uptime`, `session.lock`)
//! - `system.substrate.*` (supervisor detection for systemd/runit/OpenRC, detached delayed `substrate.restart`)
//!
//! All parsers, planners, and dry-run receipts are pure Rust and unit-tested cross-platform
//! on both Windows and Linux.

use crate::identity::InitSystem;
#[cfg(unix)]
use crate::namespaces::{
    CMD_TIMEOUT, command_in_path, run_cmd_capture, run_cmd_capture_bounded_with_env,
};
use s2_engine::{PowerActionScheduler, S2Error};
use s2_spec::{
    NamespaceReceipt, PowerStatus, SessionEntry, SessionOverview, WolNicInfo, format_mac_address,
    parse_mac_address,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::Ipv4Addr;
use std::path::Path;
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
const IP_ADDR_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(unix)]
const PROBE_CMD_TIMEOUT: Duration = Duration::from_millis(1_500);
#[cfg(unix)]
const MAX_CMD_BYTES: usize = 512 * 1024;
#[cfg(unix)]
const MAX_LOGINCTL_SESSIONS: usize = 64;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ============================================================================
// BACKEND LABELS
// ============================================================================

/// Canonical backend identifier for `system.power.*` on Linux.
pub fn power_backend_for(init: InitSystem) -> &'static str {
    match init {
        InitSystem::Systemd => "linux/systemd-power",
        InitSystem::OpenRc => "linux/openrc-power",
        InitSystem::Runit => "linux/runit-power",
        InitSystem::Unknown => "linux/posix-power",
    }
}

/// Canonical backend identifier for `system.session.*` on Linux.
pub fn session_backend_for(init: InitSystem) -> &'static str {
    match init {
        InitSystem::Systemd => "linux/loginctl",
        InitSystem::OpenRc | InitSystem::Runit | InitSystem::Unknown => "linux/utmp-who",
    }
}

/// Canonical backend identifier for `system.substrate.*` on Linux.
pub fn substrate_backend_for(init: InitSystem) -> &'static str {
    match init {
        InitSystem::Systemd => "linux/systemd-unit",
        InitSystem::OpenRc => "linux/openrc-service",
        InitSystem::Runit => "linux/runit-sv",
        InitSystem::Unknown => "linux/foreground",
    }
}

// ============================================================================
// SYSTEM.POWER — PURE PARSERS & LIVE PROBES
// ============================================================================

/// Parses Debian/Ubuntu `/var/run/reboot-required` (or `/run/reboot-required`) and optional
/// `.pkgs` companion file into a human-readable reboot reason.
pub fn parse_reboot_required_files(
    marker_text: Option<&str>,
    pkgs_text: Option<&str>,
) -> Option<String> {
    let raw_marker = marker_text?;
    let mut pkgs = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(raw_pkgs) = pkgs_text {
        for line in raw_pkgs.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                pkgs.push(trimmed.to_owned());
            }
        }
    }
    if !pkgs.is_empty() {
        let summary = if pkgs.len() <= 6 {
            pkgs.join(", ")
        } else {
            format!("{}, +{} more", pkgs[..6].join(", "), pkgs.len() - 6)
        };
        return Some(format!("System restart required (packages: {summary})"));
    }

    let cleaned = raw_marker
        .lines()
        .map(|l| l.trim().trim_matches('*').trim())
        .find(|l| !l.is_empty())
        .unwrap_or("System restart required");
    Some(cleaned.to_owned())
}

/// Detects kernel module directory mismatch: running `uname -r` from `/proc/sys/kernel/osrelease`
/// is missing under `/lib/modules/<release>` while `/lib/modules` contains other kernel versions.
pub fn detect_kernel_module_mismatch(
    running_release: &str,
    installed_modules: &[String],
) -> Option<String> {
    let rel = running_release.trim();
    if rel.is_empty() || installed_modules.is_empty() {
        return None;
    }
    if installed_modules.iter().any(|m| m.trim() == rel) {
        return None;
    }
    let mut others: Vec<&str> = installed_modules
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    others.sort_unstable();
    others.dedup();
    if others.is_empty() {
        return None;
    }
    Some(format!(
        "Running kernel `{rel}` modules missing in /lib/modules (installed: {}) — kernel update pending reboot",
        others.join(", ")
    ))
}

/// Parses `ostree admin status` output to detect a staged pending deployment.
///
/// In `ostree admin status`, deployments are listed in boot priority order (first = default
/// next boot), and the currently booted deployment is prefixed with `*` (or `●`).
/// Having multiple deployments (current + rollback) is normal on OSTree; a reboot is pending
/// only when the top default deployment is NOT the currently booted deployment.
pub fn parse_ostree_admin_status(output: &str) -> Option<String> {
    let mut deployments: Vec<(bool, String)> = Vec::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("* ")
            .or_else(|| line.strip_prefix("● "))
        {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                deployments.push((true, trimmed.to_owned()));
            }
        } else if !line.starts_with("   ") && !line.starts_with('\t') {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                deployments.push((false, trimmed.to_owned()));
            }
        }
    }
    let (first_booted, first_label) = deployments.first()?;
    if *first_booted {
        return None;
    }
    // Confirm there is an actual booted deployment below it so empty/error output never false-positives.
    if deployments.iter().any(|(booted, _)| *booted) {
        Some(format!(
            "Pending OSTree deployment staged for next boot ({first_label})"
        ))
    } else {
        None
    }
}

/// Pure BLS + `/proc/cmdline` OSTree pending deployment detector.
///
/// Compares the `ostree=<path>` token in `/proc/cmdline` against the highest-version
/// `/boot/loader/entries/ostree-*.conf` entry.
pub fn detect_ostree_pending_bls(
    proc_cmdline: &str,
    bls_entries: &[(u64, String)],
) -> Option<String> {
    let booted = proc_cmdline
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("ostree="))?
        .trim();
    if booted.is_empty() {
        return None;
    }
    let (_, default_next) = bls_entries.iter().max_by_key(|(ver, _)| *ver)?;
    let next_trimmed = default_next.trim();
    if !next_trimmed.is_empty() && next_trimmed != booted {
        Some(format!(
            "Pending OSTree deployment staged for next boot (`{next_trimmed}`)"
        ))
    } else {
        None
    }
}

fn read_bls_ostree_entries(bls_dir: &Path) -> Vec<(u64, String)> {
    let Ok(entries) = fs::read_dir(bls_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("ostree-") || !name_str.ends_with(".conf") {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let mut version: Option<u64> = None;
        let mut ostree_opt: Option<String> = None;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("version ") {
                version = rest.trim().parse::<u64>().ok();
            } else if let Some(rest) = trimmed.strip_prefix("options ") {
                ostree_opt = rest
                    .split_whitespace()
                    .find_map(|tok| tok.strip_prefix("ostree="))
                    .map(str::to_owned);
            }
        }
        if let (Some(ver), Some(opt)) = (version, ostree_opt) {
            out.push((ver, opt));
        }
    }
    out
}

/// Evaluates all Linux reboot-required signals from injectable filesystem paths.
#[allow(clippy::too_many_arguments)]
pub fn detect_reboot_required_from(
    run_reboot: &Path,
    var_run_reboot: &Path,
    run_pkgs: &Path,
    var_run_pkgs: &Path,
    ostree_deploy: &Path,
    proc_cmdline: &Path,
    bls_dir: &Path,
    osrelease_path: &Path,
    lib_modules: &Path,
) -> (bool, Vec<String>) {
    let mut reasons = Vec::new();

    // 1. Debian/Ubuntu `/run/reboot-required` or `/var/run/reboot-required` (+ `.pkgs`).
    // Check `/run` first and fall back to `/var/run` to avoid double-reporting when `/var/run -> /run`.
    let marker = fs::read_to_string(run_reboot)
        .ok()
        .or_else(|| fs::read_to_string(var_run_reboot).ok());
    let pkgs = fs::read_to_string(run_pkgs)
        .ok()
        .or_else(|| fs::read_to_string(var_run_pkgs).ok());
    if let Some(reason) = parse_reboot_required_files(marker.as_deref(), pkgs.as_deref()) {
        reasons.push(reason);
    }

    // 2. OSTree pending deployment (`/ostree/deploy`).
    if ostree_deploy.exists() {
        let bls_entries = read_bls_ostree_entries(bls_dir);
        let cmdline = fs::read_to_string(proc_cmdline).unwrap_or_default();
        if let Some(reason) = detect_ostree_pending_bls(&cmdline, &bls_entries) {
            reasons.push(reason);
        } else {
            #[cfg(unix)]
            if command_in_path("ostree")
                && let Ok(out) = run_cmd_capture("ostree", &["admin", "status"], PROBE_CMD_TIMEOUT)
                && out.success
                && let Some(reason) = parse_ostree_admin_status(&String::from_utf8_lossy(&out.stdout))
            {
                reasons.push(reason);
            }
        }
    }

    // 3. Running kernel release missing under `/lib/modules/<release>`.
    if let Ok(osrelease) = fs::read_to_string(osrelease_path)
        && let Ok(entries) = fs::read_dir(lib_modules)
    {
        let mut installed = Vec::new();
        for entry in entries.flatten() {
            if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false)
                && let Some(name) = entry.file_name().to_str()
            {
                installed.push(name.to_owned());
            }
        }
        if let Some(reason) = detect_kernel_module_mismatch(&osrelease, &installed) {
            reasons.push(reason);
        }
    }

    (!reasons.is_empty(), reasons)
}

/// Parses `/sys/power/state` contents and returns `true` if suspend-to-RAM (`mem`) is supported.
pub fn parse_sys_power_state_supports_suspend(content: &str) -> bool {
    content.split_whitespace().any(|tok| tok == "mem")
}

/// Cold check of whether the host kernel advertises `mem` in `/sys/power/state`.
pub fn host_supports_suspend() -> bool {
    fs::read_to_string("/sys/power/state")
        .ok()
        .is_some_and(|s| parse_sys_power_state_supports_suspend(&s))
}

/// Parses `ip -o -4 addr show` output into a map of `interface -> ipv4_broadcast`.
pub fn parse_ip_addr_broadcasts(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in output.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 4 {
            continue;
        }
        let iface_raw = tokens[1].trim_end_matches(':');
        let iface = iface_raw.split('@').next().unwrap_or(iface_raw);
        if iface.is_empty() || iface == "lo" {
            continue;
        }
        for pair in tokens.windows(2) {
            if pair[0] == "brd" && pair[1].parse::<Ipv4Addr>().is_ok() {
                map.entry(iface.to_owned())
                    .or_insert_with(|| pair[1].to_owned());
                break;
            }
        }
    }
    map
}

/// Parses `ethtool <iface>` output for Wake-on-LAN capability (`Supports Wake-on: ...g...`)
/// and active configuration (`Wake-on: g`).
pub fn parse_ethtool_wol(output: &str) -> (Option<bool>, Option<bool>, Option<String>) {
    let mut supports_raw: Option<String> = None;
    let mut wake_on_raw: Option<String> = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Supports Wake-on:") {
            let val = rest.trim();
            if !val.is_empty() {
                supports_raw = Some(val.to_owned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Wake-on:") {
            let val = rest.trim();
            if !val.is_empty() {
                wake_on_raw = Some(val.to_owned());
            }
        }
    }
    let wol_capable = supports_raw.as_deref().map(|v| v.contains('g'));
    let wol_enabled = wake_on_raw.as_deref().map(|v| v.contains('g'));
    let detail = match (&supports_raw, &wake_on_raw) {
        (Some(sup), Some(cur)) => Some(format!("Supports Wake-on: {sup}; Wake-on: {cur}")),
        (None, Some(cur)) => Some(format!("Wake-on: {cur}")),
        (Some(sup), None) => Some(format!("Supports Wake-on: {sup}")),
        (None, None) => None,
    };
    (wol_capable, wol_enabled, detail)
}

/// Ethernet-like wireless devices use a different wake mechanism (WoWLAN).
pub(crate) fn wired_device(dir: &Path) -> bool {
    dir.file_name().and_then(|n| n.to_str())
        .is_some_and(|n| n != "lo" && !n.starts_with('-'))
        && dir.join("device").is_dir()
        && !dir.join("wireless").exists()
        && !dir.join("phy80211").exists()
        && fs::read_to_string(dir.join("type")).is_ok_and(|s| s.trim() == "1")
}

pub(crate) fn ethtool_command() -> Option<&'static str> {
    ["/usr/sbin/ethtool", "/sbin/ethtool", "/usr/bin/ethtool",
        "/nix/var/nix/profiles/default/bin/ethtool"]
        .into_iter().find(|path| Path::new(path).is_file())
        .or_else(|| crate::namespaces::command_in_path("ethtool").then_some("ethtool"))
}

/// Scans `/sys/class/net/<iface>/{address,type,operstate}` for physical non-loopback Ethernet NICs
/// with valid non-zero MACs, enriched with IPv4 broadcast addresses and optional `ethtool` WoL state.
pub fn scan_wol_nics_from(
    sys_net_dir: &Path,
    broadcasts: &BTreeMap<String, String>,
    ethtool_lookup: impl Fn(&str) -> Option<String>,
) -> Vec<WolNicInfo> {
    let Ok(entries) = fs::read_dir(sys_net_dir) else {
        return Vec::new();
    };
    let mut nics = Vec::new();
    for entry in entries.flatten() {
        let iface_os = entry.file_name();
        let Some(iface) = iface_os.to_str() else {
            continue;
        };
        let dir = entry.path();
        if !wired_device(&dir) {
            continue;
        }

        let Some(mac_raw) = fs::read_to_string(dir.join("address")).ok() else {
            continue;
        };
        let Ok(mac_bytes) = parse_mac_address(&mac_raw) else {
            continue;
        };
        let mac = format_mac_address(mac_bytes);

        let operstate = fs::read_to_string(dir.join("operstate"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let (wol_capable, wol_enabled, ethtool_detail) = match ethtool_lookup(iface) {
            Some(out) => parse_ethtool_wol(&out),
            None => (None, None, None),
        };

        let detail = match (ethtool_detail, operstate) {
            (Some(et), Some(op)) => Some(format!("{et}, operstate={op}")),
            (Some(et), None) => Some(et),
            (None, Some(op)) => Some(format!("operstate={op}")),
            (None, None) => None,
        };

        nics.push(WolNicInfo {
            interface: iface.to_owned(),
            mac,
            ipv4_broadcast: broadcasts.get(iface).cloned(),
            wol_capable,
            wol_enabled,
            detail,
        });
    }
    nics.sort_by(|a, b| a.interface.cmp(&b.interface));
    nics
}

/// Reads live Linux power readiness, reboot-required diagnostics, WoL NICs, and pending schedule.
pub fn read_power_status(scheduler: &PowerActionScheduler) -> PowerStatus {
    let (reboot_required, reboot_reasons) = detect_reboot_required_from(
        Path::new("/run/reboot-required"),
        Path::new("/var/run/reboot-required"),
        Path::new("/run/reboot-required.pkgs"),
        Path::new("/var/run/reboot-required.pkgs"),
        Path::new("/ostree/deploy"),
        Path::new("/proc/cmdline"),
        Path::new("/boot/loader/entries"),
        Path::new("/proc/sys/kernel/osrelease"),
        Path::new("/lib/modules"),
    );

    let supports_suspend = host_supports_suspend();

    #[cfg(unix)]
    let broadcasts = if command_in_path("ip") {
        run_cmd_capture("ip", &["-o", "-4", "addr", "show"], IP_ADDR_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .map(|o| parse_ip_addr_broadcasts(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    #[cfg(not(unix))]
    let broadcasts = BTreeMap::new();

    #[cfg(unix)]
    let ethtool = ethtool_command();

    let wol_nics = scan_wol_nics_from(Path::new("/sys/class/net"), &broadcasts, |iface| {
        #[cfg(unix)]
        {
            run_cmd_capture(ethtool?, &[iface], PROBE_CMD_TIMEOUT)
                .ok()
                .filter(|o| o.success)
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        }
        #[cfg(not(unix))]
        {
            let _ = iface;
            None
        }
    });

    PowerStatus {
        reboot_required,
        reboot_reasons,
        supports_suspend,
        wol_nics,
        pending_action: scheduler.pending(),
    }
}

// ============================================================================
// SYSTEM.POWER — ACTIONS (`reboot`, `shutdown`, `suspend`, `cancel`)
// ============================================================================

/// Resolves `(program, args, display_command)` for a Linux power action based on [`InitSystem`].
pub fn native_power_command(
    init: InitSystem,
    action: &str,
) -> Option<(&'static str, &'static [&'static str], &'static str)> {
    match (init, action) {
        (InitSystem::Systemd, "reboot") => Some(("systemctl", &["reboot"], "systemctl reboot")),
        (InitSystem::Systemd, "shutdown") => {
            Some(("systemctl", &["poweroff"], "systemctl poweroff"))
        }
        (InitSystem::Systemd, "suspend") => Some(("systemctl", &["suspend"], "systemctl suspend")),
        (_, "reboot") => Some(("reboot", &[], "reboot")),
        (_, "shutdown") => Some(("poweroff", &[], "poweroff")),
        (_, "suspend") => Some(("zzz", &[], "zzz")),
        (_, "cancel") => Some(("shutdown", &["-c"], "shutdown -c")),
        _ => None,
    }
}

/// Executes or dry-run plans a Linux power action (`reboot`, `shutdown`, `suspend`, `cancel`).
pub fn execute_power_action(
    init: InitSystem,
    elevated: bool,
    scheduler: &PowerActionScheduler,
    action: &str,
    delay_secs: u64,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let norm = action.trim().to_ascii_lowercase();
    let Some((prog, cmd_args, native_cmd)) = native_power_command(init, &norm) else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.power.{norm}"),
            host: "linux".into(),
            reason: format!(
                "unsupported power action `{action}` (supported: reboot, shutdown, suspend, cancel)"
            ),
            siblings: vec!["system.power".into()],
        });
    };

    let backend = power_backend_for(init).to_owned();
    let elevation_required = matches!(norm.as_str(), "reboot" | "shutdown" | "cancel");

    if dry_run {
        let prev = scheduler.pending();
        let (current, message) = if norm == "cancel" {
            let msg = match &prev {
                Some(p) => format!(
                    "[dry-run] Would cancel pending `{}` (native: `{native_cmd}`)",
                    p.action
                ),
                None => format!(
                    "[dry-run] Would run `{native_cmd}` to cancel any pending host shutdown/reboot."
                ),
            };
            (json!({ "cancelled": true }), msg)
        } else {
            (
                json!({ "action": norm, "delay_secs": delay_secs }),
                format!(
                    "[dry-run] Would schedule `{norm}` in {delay_secs}s via `{native_cmd}`{}",
                    if elevation_required {
                        " (requires elevation)"
                    } else {
                        ""
                    }
                ),
            )
        };
        return Ok(NamespaceReceipt {
            namespace: format!("system.power.{norm}"),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required,
            elapsed_ms: 0,
            previous: prev.map(|p| json!(p)),
            current: Some(current),
            message,
            native_action: Some(native_cmd.to_owned()),
            inspect_cmd: Some("s2 get power".into()),
        });
    }

    if elevation_required && !elevated {
        return Err(S2Error::Adapter(format!(
            "elevation required: `system.power.{norm}` requires root/sudo privileges on Linux"
        )));
    }

    if norm == "cancel" {
        let prev = scheduler.cancel();
        #[cfg(unix)]
        let os_cancelled = if command_in_path("shutdown") {
            run_cmd_capture("shutdown", &["-c"], IP_ADDR_TIMEOUT)
                .map(|o| o.success)
                .unwrap_or(false)
        } else {
            false
        };
        #[cfg(not(unix))]
        let os_cancelled = false;

        let cancelled = prev.is_some() || os_cancelled;
        let message = match &prev {
            Some(p) => format!("Cancelled pending `{}` power action.", p.action),
            None if os_cancelled => "Cancelled pending OS-level shutdown via `shutdown -c`.".into(),
            None => "No pending power action was scheduled.".into(),
        };
        return Ok(NamespaceReceipt {
            namespace: "system.power.cancel".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: if cancelled {
                "applied".into()
            } else {
                "no_op".into()
            },
            backend,
            elevation_required: true,
            elapsed_ms: 0,
            previous: prev.map(|p| json!(p)),
            current: Some(json!({ "cancelled": cancelled })),
            message,
            native_action: Some(native_cmd.to_owned()),
            inspect_cmd: Some("s2 get power".into()),
        });
    }

    let prev = scheduler.pending();
    let scheduled = scheduler.schedule(&norm, delay_secs, native_cmd, move || {
        #[cfg(unix)]
        {
            if delay_secs == 0 {
                // Ensure HTTP/CLI receipt flushes cleanly before sockets tear down or userspace freezes.
                std::thread::sleep(Duration::from_millis(200));
            }
            let _ = Command::new(prog)
                .args(cmd_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(not(unix))]
        {
            let _ = (prog, cmd_args, delay_secs);
        }
    });

    Ok(NamespaceReceipt {
        namespace: format!("system.power.{norm}"),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required,
        elapsed_ms: 0,
        previous: prev.map(|p| json!(p)),
        current: Some(json!(scheduled)),
        message: format!(
            "Scheduled `{norm}` in {delay_secs}s via `{native_cmd}` (cancelable via `s2 run power.cancel`)."
        ),
        native_action: Some(native_cmd.to_owned()),
        inspect_cmd: Some("s2 get power".into()),
    })
}

// ============================================================================
// SYSTEM.SESSION — PURE PARSERS & LIVE PROBES (`loginctl` + `who -u`)
// ============================================================================

/// Howard Hinnant's `days_from_civil` (inverse of `format_unix_utc`, zero external crates).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Extracts `(year, month, day)` in UTC from Unix epoch seconds.
fn civil_from_unix_secs(secs: i64) -> (i64, u32, u32) {
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn parse_tz_offset_secs(tz: &str) -> i64 {
    let t = tz.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("UTC") || t.eq_ignore_ascii_case("GMT") || t == "Z" {
        return 0;
    }
    let b = t.as_bytes();
    if (b[0] == b'+' || b[0] == b'-') && (b.len() == 5 || b.len() == 6) {
        let sign = if b[0] == b'-' { -1i64 } else { 1i64 };
        let clean = t[1..].replace(':', "");
        if clean.len() == 4
            && let (Ok(hh), Ok(mm)) = (clean[0..2].parse::<i64>(), clean[2..4].parse::<i64>())
        {
            return sign * (hh * 3_600 + mm * 60);
        }
    }
    match t.to_ascii_uppercase().as_str() {
        "EST" => -5 * 3_600,
        "EDT" => -4 * 3_600,
        "CST" => -6 * 3_600,
        "CDT" => -5 * 3_600,
        "MST" => -7 * 3_600,
        "MDT" => -6 * 3_600,
        "PST" => -8 * 3_600,
        "PDT" => -7 * 3_600,
        "CET" => 3_600,
        "CEST" => 2 * 3_600,
        "BST" => 3_600,
        "JST" => 9 * 3_600,
        _ => 0,
    }
}

fn parse_iso_date_hms(date_str: &str, time_str: &str, tz: Option<&str>) -> Option<u64> {
    let mut dp = date_str.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: u32 = dp.next()?.parse().ok()?;
    let day: u32 = dp.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut tp = time_str.split(':');
    let hour: i64 = tp.next()?.parse().ok()?;
    let min: i64 = tp.next()?.parse().ok()?;
    let sec: i64 = tp
        .next()
        .and_then(|s| s.split('.').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let offset = tz.map(parse_tz_offset_secs).unwrap_or(0);
    let unix_secs = days * 86_400 + hour * 3_600 + min * 60 + sec - offset;
    if unix_secs < 0 {
        None
    } else {
        Some((unix_secs as u64).saturating_mul(1_000))
    }
}

/// Parses systemd `loginctl show-session` `Timestamp=` strings into Unix epoch milliseconds.
///
/// Supports `Mon 2026-04-20 09:15:30 UTC`, `2026-04-20 09:15:30 +0200`, `@1776676530`,
/// and raw Unix microseconds/seconds.
pub fn parse_systemd_timestamp_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("n/a") || trimmed == "0" {
        return None;
    }
    if let Some(at_rest) = trimmed.strip_prefix('@') {
        let secs: u64 = at_rest.split('.').next()?.parse().ok()?;
        return Some(secs.saturating_mul(1_000));
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let n: u64 = trimmed.parse().ok()?;
        return if n >= 100_000_000_000_000 {
            Some(n / 1_000) // microseconds -> ms
        } else if n >= 100_000_000_000 {
            Some(n) // already ms
        } else {
            Some(n.saturating_mul(1_000)) // seconds -> ms
        };
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    // Skip optional leading weekday like "Mon" / "Tue"
    let start = if tokens.first().is_some_and(|t| !t.contains('-')) {
        1
    } else {
        0
    };
    let date_tok = tokens.get(start)?;
    let time_tok = tokens.get(start + 1)?;
    let tz_tok = tokens.get(start + 2).copied();
    parse_iso_date_hms(date_tok, time_tok, tz_tok)
}

fn parse_yes_no(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Parses `loginctl list-sessions --no-legend` output into session IDs.
pub fn parse_loginctl_list_sessions(output: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(first) = trimmed.split_whitespace().next() else {
            continue;
        };
        if first.eq_ignore_ascii_case("SESSION") {
            continue;
        }
        ids.push(first.to_owned());
    }
    ids
}

/// Parses `loginctl show-session <id> -p Name -p Type -p Seat -p TTY -p State -p Timestamp -p LockedHint -p Remote`
/// output into a typed [`SessionEntry`].
pub fn parse_loginctl_show_session(
    session_id: &str,
    output: &str,
    now_ms: u64,
) -> Option<SessionEntry> {
    let mut kv = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            kv.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    let user = kv.get("Name").filter(|s| !s.is_empty())?.clone();
    let session_type = kv
        .get("Type")
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "unspecified".into());
    let seat = kv.get("Seat").filter(|s| !s.is_empty()).cloned();
    let tty = kv.get("TTY").filter(|s| !s.is_empty()).cloned();
    let state = kv
        .get("State")
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "active".into());
    let started_at_ms = kv
        .get("Timestamp")
        .and_then(|raw| parse_systemd_timestamp_ms(raw));
    let uptime_secs = started_at_ms
        .map(|start| now_ms.saturating_sub(start) / 1_000)
        .unwrap_or(0);
    let locked = kv.get("LockedHint").and_then(|v| parse_yes_no(v));
    let remote = kv.get("Remote").and_then(|v| parse_yes_no(v)).unwrap_or(false);

    Some(SessionEntry {
        id: session_id.to_owned(),
        user,
        session_type,
        seat,
        tty,
        state,
        uptime_secs,
        started_at_ms,
        locked,
        remote,
    })
}

fn month_abbrev_to_num(m: &str) -> Option<u32> {
    match m.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

/// Parses `who -u` (GNU coreutils) or `who` (BusyBox/Alpine/Void) output into [`SessionEntry`] rows.
pub fn parse_who_u(output: &str, now_ms: u64) -> Vec<SessionEntry> {
    let (cur_year, _, _) = civil_from_unix_secs((now_ms / 1_000) as i64);
    let mut entries = Vec::new();

    for (idx, line) in output.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 4 {
            continue;
        }
        let user = tokens[0].to_owned();
        let tty = tokens[1].to_owned();

        // Detect trailing `(...)` host field if present.
        let host_hint = tokens
            .last()
            .filter(|t| t.starts_with('(') && t.ends_with(')'))
            .map(|t| &t[1..t.len() - 1]);
        let remote = host_hint.is_some_and(|h| !h.is_empty() && !h.starts_with(':'));

        let session_type = if tty.starts_with(':') || host_hint.is_some_and(|h| h.starts_with(':'))
        {
            "x11".to_owned()
        } else if remote {
            "ssh".to_owned()
        } else {
            "tty".to_owned()
        };

        // Parse timestamp: either `YYYY-MM-DD HH:MM` (tokens[2], tokens[3]) or `Mon DD HH:MM` (tokens[2..5]).
        let started_at_ms = if tokens[2].contains('-') {
            parse_iso_date_hms(tokens[2], tokens[3], None)
        } else if let (Some(month), Some(day_tok), Some(time_tok)) = (
            month_abbrev_to_num(tokens[2]),
            tokens.get(3),
            tokens.get(4),
        ) {
            day_tok.parse::<u32>().ok().and_then(|day| {
                let mut ts = parse_iso_date_hms(
                    &format!("{cur_year:04}-{month:02}-{day:02}"),
                    time_tok,
                    None,
                )?;
                // Handle Dec -> Jan rollover when login occurred in previous calendar year.
                if ts > now_ms.saturating_add(86_400_000) {
                    ts = parse_iso_date_hms(
                        &format!("{:04}-{month:02}-{day:02}", cur_year - 1),
                        time_tok,
                        None,
                    )?;
                }
                Some(ts)
            })
        } else {
            None
        };

        let uptime_secs = started_at_ms
            .map(|start| now_ms.saturating_sub(start) / 1_000)
            .unwrap_or(0);

        let safe_tty = tty.replace(['/', ':'], "_");
        entries.push(SessionEntry {
            id: format!("who-{safe_tty}-{}", idx + 1),
            user,
            session_type,
            seat: None,
            tty: Some(tty),
            state: "active".into(),
            uptime_secs,
            started_at_ms,
            locked: None,
            remote,
        });
    }

    entries
}

/// Returns `true` when `entry` represents an active graphical (`wayland` or `x11`) session.
pub fn is_active_graphical_session(entry: &SessionEntry) -> bool {
    matches!(entry.session_type.as_str(), "wayland" | "x11") && entry.state == "active"
}

/// Aggregates parsed [`SessionEntry`] rows into a [`SessionOverview`], distinguishing
/// `session.uptime` from kernel uptime and returning `active_count: 0, uptime_secs: None`
/// honestly when no interactive sessions are logged in.
pub fn build_session_overview(init: InitSystem, raw_sessions: Vec<SessionEntry>) -> SessionOverview {
    let sessions: Vec<SessionEntry> = raw_sessions
        .into_iter()
        .filter(|s| matches!(s.state.as_str(), "active" | "online"))
        .collect();

    if sessions.is_empty() {
        return SessionOverview {
            active_count: 0,
            primary_user: None,
            uptime_secs: None,
            started_at_ms: None,
            locked: None,
            lock_supported: false,
            sessions: Vec::new(),
        };
    }

    let lock_supported =
        init == InitSystem::Systemd && sessions.iter().any(is_active_graphical_session);

    // Choose primary interactive session:
    // 0: active graphical (wayland/x11), 1: active local non-remote TTY, 2: any active/online session.
    // Within the same tier, prefer the earliest started session (longest session uptime).
    let primary = sessions.iter().min_by_key(|s| {
        let tier: u8 = if is_active_graphical_session(s) {
            0
        } else if !s.remote && s.state == "active" {
            1
        } else {
            2
        };
        let started_order = s.started_at_ms.unwrap_or(u64::MAX);
        (tier, started_order, std::cmp::Reverse(s.uptime_secs))
    });

    let (primary_user, uptime_secs, started_at_ms, locked) = match primary {
        Some(p) => (
            Some(p.user.clone()),
            Some(p.uptime_secs),
            p.started_at_ms,
            p.locked,
        ),
        None => (None, None, None, None),
    };

    SessionOverview {
        active_count: sessions.len(),
        primary_user,
        uptime_secs,
        started_at_ms,
        locked,
        lock_supported,
        sessions,
    }
}

/// Reads active interactive sessions on Linux via `loginctl` (systemd) or `who -u` (non-systemd fallback).
pub fn read_session_overview(init: InitSystem) -> SessionOverview {
    #[cfg(unix)]
    {
        let now_ms = now_epoch_ms();
        let utc_env = [("TZ", "UTC"), ("LC_ALL", "C")];

        if init == InitSystem::Systemd
            && command_in_path("loginctl")
            && let Ok(list_out) = run_cmd_capture_bounded_with_env(
                "loginctl",
                &["list-sessions", "--no-legend"],
                &utc_env,
                IP_ADDR_TIMEOUT,
                MAX_CMD_BYTES,
            )
            && list_out.success
        {
            let ids = parse_loginctl_list_sessions(&String::from_utf8_lossy(&list_out.stdout));
            let mut entries = Vec::with_capacity(ids.len().min(MAX_LOGINCTL_SESSIONS));
            for id in ids.into_iter().take(MAX_LOGINCTL_SESSIONS) {
                if let Ok(show_out) = run_cmd_capture_bounded_with_env(
                    "loginctl",
                    &[
                        "show-session",
                        &id,
                        "-p",
                        "Name",
                        "-p",
                        "Type",
                        "-p",
                        "Seat",
                        "-p",
                        "TTY",
                        "-p",
                        "State",
                        "-p",
                        "Timestamp",
                        "-p",
                        "LockedHint",
                        "-p",
                        "Remote",
                    ],
                    &utc_env,
                    PROBE_CMD_TIMEOUT,
                    MAX_CMD_BYTES,
                ) && show_out.success
                    && let Some(entry) = parse_loginctl_show_session(
                        &id,
                        &String::from_utf8_lossy(&show_out.stdout),
                        now_ms,
                    )
                {
                    entries.push(entry);
                }
            }
            return build_session_overview(init, entries);
        }

        if command_in_path("who") {
            let who_out = run_cmd_capture_bounded_with_env(
                "who",
                &["-u"],
                &utc_env,
                IP_ADDR_TIMEOUT,
                MAX_CMD_BYTES,
            )
            .ok()
            .filter(|o| o.success)
            .or_else(|| {
                run_cmd_capture_bounded_with_env(
                    "who",
                    &[],
                    &utc_env,
                    IP_ADDR_TIMEOUT,
                    MAX_CMD_BYTES,
                )
                .ok()
                .filter(|o| o.success)
            });

            if let Some(out) = who_out {
                let entries = parse_who_u(&String::from_utf8_lossy(&out.stdout), now_ms);
                return build_session_overview(init, entries);
            }
        }

        SessionOverview::default()
    }
    #[cfg(not(unix))]
    {
        let _ = init;
        let _ = now_epoch_ms();
        SessionOverview::default()
    }
}

/// Pure/injectable implementation of `system.session.lock` for deterministic testing and live execution.
pub fn execute_session_lock_with_overview(
    init: InitSystem,
    overview: &SessionOverview,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if init != InitSystem::Systemd {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: "linux".into(),
            reason: "interactive session locking requires systemd-logind (`loginctl`) on Linux"
                .into(),
            siblings: vec!["system.session".into()],
        });
    }

    let Some(target) = overview
        .sessions
        .iter()
        .find(|s| is_active_graphical_session(s))
    else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: "linux".into(),
            reason: "no active graphical (Wayland/X11) session found to lock on this host".into(),
            siblings: vec!["system.session".into()],
        });
    };

    let native_action = format!("loginctl lock-session {}", target.id);
    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: "linux/loginctl".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: target.locked.map(|v| json!(v)),
            current: Some(json!(true)),
            message: format!(
                "[dry-run] Would lock active {} session `{}` for `{}` via `{native_action}`.",
                target.session_type, target.id, target.user
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get session".into()),
        });
    }

    #[cfg(unix)]
    {
        let started = Instant::now();
        let out = run_cmd_capture("loginctl", &["lock-session", &target.id], CMD_TIMEOUT)
            .map_err(S2Error::Adapter)?;
        if !out.success {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(S2Error::Adapter(format!(
                "`{native_action}` failed: {stderr}"
            )));
        }
        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        Ok(NamespaceReceipt {
            namespace: "system.session.lock".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: "linux/loginctl".into(),
            elevation_required: false,
            elapsed_ms,
            previous: target.locked.map(|v| json!(v)),
            current: Some(json!(true)),
            message: format!(
                "Locked active {} session `{}` for `{}`.",
                target.session_type, target.id, target.user
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get session".into()),
        })
    }
    #[cfg(not(unix))]
    {
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.session.lock".into(),
            host: "linux".into(),
            reason: "`loginctl lock-session` is only available on Linux hosts".into(),
            siblings: vec!["system.session".into()],
        })
    }
}

/// Locks the active graphical Linux session via `loginctl lock-session <id>` on systemd.
pub fn execute_session_lock(init: InitSystem, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let overview = read_session_overview(init);
    execute_session_lock_with_overview(init, &overview, dry_run)
}

// ============================================================================
// SYSTEM.SUBSTRATE — SUPERVISOR DETECTION & DETACHED DELAYED RESTART
// ============================================================================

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
        InitSystem::Unknown => None,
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

    let backend = substrate_backend_for(init).to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: true,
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

    if !elevated {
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
            elevation_required: true,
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

// ============================================================================
// PLATFORM-INDEPENDENT UNIT TESTS (RUN ON WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "s2-linux-op-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn reboot_required_parsers_handle_debian_ostree_and_kernel_mismatch() {
        // Debian/Ubuntu reboot-required + pkgs
        let r1 = parse_reboot_required_files(
            Some("*** System restart required ***\n"),
            Some("linux-image-6.8.0-45-generic\nlibc6\nlinux-image-6.8.0-45-generic\n"),
        )
        .expect("should report reboot required with packages");
        assert!(r1.contains("linux-image-6.8.0-45-generic"));
        assert!(r1.contains("libc6"));

        let r2 = parse_reboot_required_files(Some("*** System restart required ***\n"), None)
            .expect("marker without pkgs");
        assert_eq!(r2, "System restart required");
        assert!(parse_reboot_required_files(None, Some("libc6\n")).is_none());

        // Kernel module mismatch
        assert!(
            detect_kernel_module_mismatch(
                "6.12.5-arch1-1",
                &["6.12.5-arch1-1".into(), "6.12.4-arch1-1".into()]
            )
            .is_none()
        );
        let k_mismatch = detect_kernel_module_mismatch(
            "6.12.5-arch1-1\n",
            &["6.12.8-arch1-1".into()],
        )
        .expect("missing running kernel modules should trigger reboot reason");
        assert!(k_mismatch.contains("6.12.5-arch1-1"));
        assert!(k_mismatch.contains("6.12.8-arch1-1"));
        assert!(detect_kernel_module_mismatch("6.12.5-arch1-1", &[]).is_none());

        // OSTree admin status: booted is first => NO reboot required (rollback is normal!)
        let ostree_clean = "\
* fedora 111111111111.0
    Version: 41.20260410.0
  fedora 000000000000.0 (rollback)
    Version: 41.20260401.0
";
        assert!(parse_ostree_admin_status(ostree_clean).is_none());

        // OSTree admin status: staged pending deployment above booted => reboot required
        let ostree_pending = concat!(
            "  fedora 222222222222.0\n",
            "    Version: 41.20260420.0\n",
            "* fedora 111111111111.0\n",
            "    Version: 41.20260410.0\n",
        );
        let pending_reason =
            parse_ostree_admin_status(ostree_pending).expect("pending ostree deployment");
        assert!(pending_reason.contains("222222222222.0"));

        // BLS + /proc/cmdline OSTree detector
        let cmdline = "BOOT_IMAGE=/vmlinuz ostree=/ostree/boot.1/fedora/aaa/0 quiet";
        assert!(
            detect_ostree_pending_bls(
                cmdline,
                &[
                    (1, "/ostree/boot.0/fedora/old/0".into()),
                    (2, "/ostree/boot.1/fedora/aaa/0".into()),
                ]
            )
            .is_none()
        );
        let bls_pending = detect_ostree_pending_bls(
            cmdline,
            &[
                (2, "/ostree/boot.1/fedora/aaa/0".into()),
                (3, "/ostree/boot.0/fedora/bbb/0".into()),
            ],
        )
        .expect("newer BLS entry should trigger pending reason");
        assert!(bls_pending.contains("/ostree/boot.0/fedora/bbb/0"));
    }

    #[test]
    fn detect_reboot_required_from_fixture_fs_combines_and_dedups_signals() {
        let root = unique_temp_dir("reboot-fs");
        let run_reboot = root.join("run_reboot");
        let var_run_reboot = root.join("var_run_reboot");
        let run_pkgs = root.join("run_pkgs");
        let var_run_pkgs = root.join("var_run_pkgs");
        let ostree_deploy = root.join("ostree_deploy");
        let cmdline = root.join("cmdline");
        let bls_dir = root.join("bls");
        let osrelease = root.join("osrelease");
        let lib_modules = root.join("modules");

        fs::write(&run_reboot, "*** System restart required ***\n").unwrap();
        fs::write(&var_run_reboot, "*** System restart required ***\n").unwrap();
        fs::write(&run_pkgs, "linux-base\n").unwrap();
        fs::create_dir_all(&ostree_deploy).unwrap();
        fs::create_dir_all(&bls_dir).unwrap();
        fs::write(&cmdline, "ostree=/ostree/boot.0/fedora/cur/0 quiet").unwrap();
        fs::write(
            bls_dir.join("ostree-2.conf"),
            "title Fedora\nversion 2\noptions ostree=/ostree/boot.1/fedora/new/0 quiet\n",
        )
        .unwrap();
        fs::write(&osrelease, "6.11.0-1-generic\n").unwrap();
        fs::create_dir_all(lib_modules.join("6.12.0-1-generic")).unwrap();

        let (req, reasons) = detect_reboot_required_from(
            &run_reboot,
            &var_run_reboot,
            &run_pkgs,
            &var_run_pkgs,
            &ostree_deploy,
            &cmdline,
            &bls_dir,
            &osrelease,
            &lib_modules,
        );
        assert!(req);
        assert_eq!(reasons.len(), 3, "expected 3 distinct reasons: {reasons:?}");
        assert!(reasons[0].contains("linux-base"));
        assert!(reasons[1].contains("OSTree"));
        assert!(reasons[2].contains("6.11.0-1-generic"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sys_power_state_ip_broadcast_ethtool_and_sysfs_wol_parsers_work() {
        assert!(parse_sys_power_state_supports_suspend("freeze mem disk\n"));
        assert!(parse_sys_power_state_supports_suspend("mem\n"));
        assert!(!parse_sys_power_state_supports_suspend("freeze disk\n"));
        assert!(!parse_sys_power_state_supports_suspend(""));

        let ip_out = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: enp3s0    inet 192.168.1.42/24 brd 192.168.1.255 scope global dynamic noprefixroute enp3s0\\       valid_lft 86000sec preferred_lft 86000sec
3: wlp4s0    inet 10.0.0.15/24 metric 600 brd 10.0.0.255 scope global dynamic wlp4s0\\       valid_lft 43200sec preferred_lft 43200sec
4: eth0@if5  inet 172.17.0.2/16 brd 172.17.255.255 scope global eth0\\       valid_lft forever preferred_lft forever
";
        let brds = parse_ip_addr_broadcasts(ip_out);
        assert_eq!(brds.get("enp3s0").map(String::as_str), Some("192.168.1.255"));
        assert_eq!(brds.get("wlp4s0").map(String::as_str), Some("10.0.0.255"));
        assert_eq!(brds.get("eth0").map(String::as_str), Some("172.17.255.255"));
        assert!(!brds.contains_key("lo"));

        let ethtool_enabled = "\
Settings for enp3s0:
\tSupported ports: [ TP ]
\tSupports Wake-on: pumbg
\tWake-on: g
\tLink detected: yes
";
        assert_eq!(
            parse_ethtool_wol(ethtool_enabled),
            (
                Some(true),
                Some(true),
                Some("Supports Wake-on: pumbg; Wake-on: g".into())
            )
        );

        let ethtool_disabled = "\
Settings for wlp4s0:
\tSupports Wake-on: pg
\tWake-on: d
";
        assert_eq!(
            parse_ethtool_wol(ethtool_disabled),
            (
                Some(true),
                Some(false),
                Some("Supports Wake-on: pg; Wake-on: d".into())
            )
        );

        // Synthetic /sys/class/net fixture: physical NIC kept, loopback & virtual docker0 skipped.
        let sys_net = unique_temp_dir("sys-net");
        let enp = sys_net.join("enp3s0");
        fs::create_dir_all(enp.join("device")).unwrap();
        fs::write(enp.join("type"), "1\n").unwrap();
        fs::write(enp.join("address"), "AA:BB:CC:11:22:33\n").unwrap();
        fs::write(enp.join("operstate"), "up\n").unwrap();

        let lo = sys_net.join("lo");
        fs::create_dir_all(&lo).unwrap();
        fs::write(lo.join("type"), "772\n").unwrap();
        fs::write(lo.join("address"), "00:00:00:00:00:00\n").unwrap();

        let docker = sys_net.join("docker0");
        fs::create_dir_all(&docker).unwrap(); // no `device` -> virtual bridge
        fs::write(docker.join("type"), "1\n").unwrap();
        fs::write(docker.join("address"), "02:42:ac:11:00:01\n").unwrap();

        let zero_mac = sys_net.join("enp9s0");
        fs::create_dir_all(zero_mac.join("device")).unwrap();
        fs::write(zero_mac.join("type"), "1\n").unwrap();
        fs::write(zero_mac.join("address"), "00:00:00:00:00:00\n").unwrap();

        let nics = scan_wol_nics_from(&sys_net, &brds, |iface| {
            if iface == "enp3s0" {
                Some(ethtool_enabled.to_owned())
            } else {
                None
            }
        });
        assert_eq!(nics.len(), 1);
        assert_eq!(nics[0].interface, "enp3s0");
        assert_eq!(nics[0].mac, "aa:bb:cc:11:22:33");
        assert_eq!(nics[0].ipv4_broadcast.as_deref(), Some("192.168.1.255"));
        assert_eq!(nics[0].wol_capable, Some(true));
        assert_eq!(nics[0].wol_enabled, Some(true));
        assert!(
            nics[0]
                .detail
                .as_deref()
                .unwrap_or("")
                .contains("operstate=up")
        );

        let _ = fs::remove_dir_all(&sys_net);
    }

    #[test]
    fn power_actions_cover_init_commands_dry_run_elevation_and_cancel() {
        let sched = PowerActionScheduler::new();

        // Systemd dry-run
        let dry_sd =
            execute_power_action(InitSystem::Systemd, false, &sched, "reboot", 10, true).unwrap();
        assert!(dry_sd.dry_run);
        assert_eq!(dry_sd.outcome, "planned_dry_run");
        assert_eq!(dry_sd.namespace, "system.power.reboot");
        assert_eq!(dry_sd.native_action.as_deref(), Some("systemctl reboot"));
        assert!(dry_sd.elevation_required);
        assert!(sched.pending().is_none());

        // OpenRC / runit command selection
        let dry_openrc =
            execute_power_action(InitSystem::OpenRc, false, &sched, "shutdown", 5, true).unwrap();
        assert_eq!(dry_openrc.native_action.as_deref(), Some("poweroff"));

        let dry_runit =
            execute_power_action(InitSystem::Runit, false, &sched, "suspend", 1, true).unwrap();
        assert_eq!(dry_runit.native_action.as_deref(), Some("zzz"));
        assert!(!dry_runit.elevation_required);

        // Elevation check on live reboot/shutdown/cancel
        for act in ["reboot", "shutdown", "cancel"] {
            let err =
                execute_power_action(InitSystem::Systemd, false, &sched, act, 5, false).unwrap_err();
            match err {
                S2Error::Adapter(msg) => assert!(
                    msg.contains("elevation required"),
                    "expected elevation error for `{act}`, got: {msg}"
                ),
                other => panic!("expected Adapter error for `{act}`, got {other:?}"),
            }
        }

        // Live schedule + cancel roundtrip (long delay immediately cancelled before execution)
        let live =
            execute_power_action(InitSystem::Systemd, true, &sched, "reboot", 60, false).unwrap();
        assert!(!live.dry_run);
        assert_eq!(live.outcome, "applied");
        assert!(sched.pending().is_some());

        let cancelled =
            execute_power_action(InitSystem::Systemd, true, &sched, "cancel", 0, false).unwrap();
        assert_eq!(cancelled.outcome, "applied");
        assert!(sched.pending().is_none());

        // Unknown action rejected honestly
        let bad = execute_power_action(InitSystem::Systemd, true, &sched, "explode", 0, true);
        assert!(matches!(bad, Err(S2Error::CapabilityUnavailable { .. })));
    }

    #[test]
    fn loginctl_and_who_parsers_distinguish_session_uptime_and_headless_zero() {
        let now_ms = parse_systemd_timestamp_ms("Mon 2026-04-20 12:00:00 UTC").unwrap();

        let list_out = "\
  2 1000 leo   seat0 tty2
  5 1000 leo         pts/0
  9 1001 bob         pts/1
";
        let ids = parse_loginctl_list_sessions(list_out);
        assert_eq!(ids, vec!["2", "5", "9"]);

        let show_wayland = "\
Name=leo
Type=wayland
Seat=seat0
TTY=tty2
State=active
Timestamp=Mon 2026-04-20 10:00:00 UTC
LockedHint=no
Remote=no
";
        let show_ssh = "\
Name=leo
Type=tty
Seat=
TTY=pts/0
State=active
Timestamp=Mon 2026-04-20 11:30:00 UTC
LockedHint=no
Remote=yes
";
        let show_closing = "\
Name=bob
Type=tty
Seat=
TTY=pts/1
State=closing
Timestamp=Mon 2026-04-20 08:00:00 UTC
LockedHint=no
Remote=yes
";

        let s1 = parse_loginctl_show_session("2", show_wayland, now_ms).unwrap();
        let s2 = parse_loginctl_show_session("5", show_ssh, now_ms).unwrap();
        let s3 = parse_loginctl_show_session("9", show_closing, now_ms).unwrap();

        assert_eq!(s1.uptime_secs, 7_200);
        assert_eq!(s1.locked, Some(false));
        assert!(!s1.remote);
        assert_eq!(s2.uptime_secs, 1_800);
        assert!(s2.remote);

        let ov = build_session_overview(InitSystem::Systemd, vec![s2, s1, s3]);
        assert_eq!(ov.active_count, 2, "closing sessions must be excluded");
        assert_eq!(ov.primary_user.as_deref(), Some("leo"));
        assert_eq!(ov.uptime_secs, Some(7_200));
        assert_eq!(ov.locked, Some(false));
        assert!(ov.lock_supported);

        // Headless SSH-only systemd host: lock_supported must be false
        let ssh_only = build_session_overview(
            InitSystem::Systemd,
            vec![parse_loginctl_show_session("5", show_ssh, now_ms).unwrap()],
        );
        assert_eq!(ssh_only.active_count, 1);
        assert_eq!(ssh_only.uptime_secs, Some(1_800));
        assert!(!ssh_only.lock_supported);

        // Zero logged-in sessions: honest empty overview with uptime_secs = None
        let empty = build_session_overview(InitSystem::Systemd, Vec::new());
        assert_eq!(empty.active_count, 0);
        assert_eq!(empty.uptime_secs, None);
        assert_eq!(empty.primary_user, None);
        assert!(!empty.lock_supported);

        // Non-systemd `who -u` (GNU + BusyBox formats)
        let who_gnu = "\
alice    tty1         2026-04-20 11:00 00:12        1234
bob      pts/0        2026-04-20 11:45   .          5678 (192.168.1.50)
";
        let who_entries = parse_who_u(who_gnu, now_ms);
        assert_eq!(who_entries.len(), 2);
        assert_eq!(who_entries[0].user, "alice");
        assert_eq!(who_entries[0].uptime_secs, 3_600);
        assert!(!who_entries[0].remote);
        assert_eq!(who_entries[1].user, "bob");
        assert_eq!(who_entries[1].session_type, "ssh");
        assert!(who_entries[1].remote);
        assert_eq!(who_entries[1].uptime_secs, 900);

        let who_ov = build_session_overview(InitSystem::Runit, who_entries);
        assert_eq!(who_ov.active_count, 2);
        assert_eq!(who_ov.primary_user.as_deref(), Some("alice"));
        assert_eq!(who_ov.uptime_secs, Some(3_600));
        assert!(!who_ov.lock_supported);

        let who_busybox = "root     tty1         Apr 20 10:30\n";
        let bb = parse_who_u(who_busybox, now_ms);
        assert_eq!(bb.len(), 1);
        assert_eq!(bb[0].user, "root");
        assert_eq!(bb[0].uptime_secs, 5_400);
    }

    #[test]
    fn session_lock_dry_run_and_headless_refusal_behave_honestly() {
        let now_ms = parse_systemd_timestamp_ms("Mon 2026-04-20 12:00:00 UTC").unwrap();
        let graphical = build_session_overview(
            InitSystem::Systemd,
            vec![SessionEntry {
                id: "42".into(),
                user: "leo".into(),
                session_type: "wayland".into(),
                seat: Some("seat0".into()),
                tty: Some("tty2".into()),
                state: "active".into(),
                uptime_secs: 600,
                started_at_ms: Some(now_ms - 600_000),
                locked: Some(false),
                remote: false,
            }],
        );
        let dry = execute_session_lock_with_overview(InitSystem::Systemd, &graphical, true)
            .expect("graphical systemd session dry-run lock");
        assert!(dry.dry_run);
        assert_eq!(dry.outcome, "planned_dry_run");
        assert_eq!(dry.namespace, "system.session.lock");
        assert_eq!(dry.native_action.as_deref(), Some("loginctl lock-session 42"));
        assert!(!dry.elevation_required);

        // Headless systemd host refuses honestly
        let headless = build_session_overview(InitSystem::Systemd, Vec::new());
        assert!(matches!(
            execute_session_lock_with_overview(InitSystem::Systemd, &headless, true),
            Err(S2Error::CapabilityUnavailable { .. })
        ));

        // Non-systemd refuses honestly
        assert!(matches!(
            execute_session_lock_with_overview(InitSystem::OpenRc, &graphical, true),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
    }

    #[test]
    fn substrate_supervisor_detection_and_restart_dry_run_cover_all_inits() {
        let root = unique_temp_dir("substrate-sup");
        let missing = root.join("missing");
        let sd_unit = root.join("s2.service");
        let runit_svc = root.join("runit_s2");
        let openrc_init = root.join("openrc_s2");
        fs::write(&sd_unit, "[Unit]\nDescription=S2\n").unwrap();
        fs::create_dir_all(&runit_svc).unwrap();
        fs::write(&openrc_init, "#!/sbin/openrc-run\n").unwrap();

        assert_eq!(
            detect_substrate_supervisor_from(
                InitSystem::Systemd,
                &sd_unit,
                &missing,
                &missing,
                &missing
            ),
            ("systemd (s2.service)".into(), true)
        );
        assert_eq!(
            detect_substrate_supervisor_from(
                InitSystem::Runit,
                &missing,
                &missing,
                &runit_svc,
                &missing
            ),
            ("runit (s2)".into(), true)
        );
        assert_eq!(
            detect_substrate_supervisor_from(
                InitSystem::OpenRc,
                &missing,
                &missing,
                &missing,
                &openrc_init
            ),
            ("openrc (s2)".into(), true)
        );
        assert_eq!(
            detect_substrate_supervisor_from(
                InitSystem::Systemd,
                &missing,
                &missing,
                &missing,
                &missing
            ),
            ("foreground".into(), false)
        );

        // Dry-run receipts for each init
        let sd_dry = execute_substrate_restart_with_supervisor(
            InitSystem::Systemd,
            "systemd (s2.service)",
            true,
            false,
            true,
        )
        .unwrap();
        assert!(sd_dry.dry_run);
        assert_eq!(sd_dry.outcome, "planned_dry_run");
        assert_eq!(
            sd_dry.native_action.as_deref(),
            Some("systemctl restart s2.service")
        );

        let runit_dry = execute_substrate_restart_with_supervisor(
            InitSystem::Runit,
            "runit (s2)",
            true,
            false,
            true,
        )
        .unwrap();
        assert_eq!(runit_dry.native_action.as_deref(), Some("sv restart s2"));

        let openrc_dry = execute_substrate_restart_with_supervisor(
            InitSystem::OpenRc,
            "openrc (s2)",
            true,
            false,
            true,
        )
        .unwrap();
        assert_eq!(
            openrc_dry.native_action.as_deref(),
            Some("rc-service s2 restart")
        );

        // Foreground refuses honestly
        assert!(matches!(
            execute_substrate_restart_with_supervisor(
                InitSystem::Systemd,
                "foreground",
                false,
                true,
                true
            ),
            Err(S2Error::CapabilityUnavailable { .. })
        ));

        // Live restart without elevation fails upfront
        let err = execute_substrate_restart_with_supervisor(
            InitSystem::Systemd,
            "systemd (s2.service)",
            true,
            false,
            false,
        )
        .unwrap_err();
        assert!(matches!(err, S2Error::Adapter(msg) if msg.contains("elevation required")));

        let _ = fs::remove_dir_all(&root);
    }
}
