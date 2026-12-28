mod adapter;
pub(crate) mod history;
#[cfg(target_os = "linux")]
mod policy;

use crate::identity::InitSystem;
use s2_engine::{PowerActionScheduler, S2Error};
use s2_spec::{NamespaceReceipt, PowerStatus, WolNicInfo, format_mac_address, parse_mac_address};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::Ipv4Addr;
use std::path::Path;

#[cfg(unix)]
use crate::command::{IP_ADDR_TIMEOUT, PROBE_CMD_TIMEOUT, command_in_path, run_cmd_capture};
/// Canonical backend identifier for `system.power.*` on Linux.
pub fn power_backend_for(init: InitSystem) -> &'static str {
    match init {
        InitSystem::Systemd => "linux/systemd-power",
        InitSystem::OpenRc => "linux/openrc-power",
        InitSystem::Runit => "linux/runit-power",
        InitSystem::S6 | InitSystem::Unknown => "linux/posix-power",
    }
}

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
        if let Some(rest) = line.strip_prefix("* ").or_else(|| line.strip_prefix("● ")) {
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
                && let Some(reason) =
                    parse_ostree_admin_status(&String::from_utf8_lossy(&out.stdout))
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

/// Accept standard and BusyBox multi-line output as well as single-line records.
pub fn parse_ip_addr_broadcasts(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut current = None;
    for line in output.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if let [index, name, ..] = fields.as_slice()
            && index.trim_end_matches(':').parse::<u32>().is_ok()
        {
            current = name
                .trim_end_matches(':')
                .split('@')
                .next()
                .filter(|s| !s.is_empty() && *s != "lo");
        }
        let Some(iface) = current else { continue };
        if fields.contains(&"inet")
            && let Some(pair) = fields
                .windows(2)
                .find(|a| a[0] == "brd" && a[1].parse::<Ipv4Addr>().is_ok())
        {
            map.entry(iface.to_owned())
                .or_insert_with(|| pair[1].to_owned());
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
    dir.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n != "lo" && !n.starts_with('-'))
        && dir.join("device").is_dir()
        && !dir.join("wireless").exists()
        && !dir.join("phy80211").exists()
        && fs::read_to_string(dir.join("type")).is_ok_and(|s| s.trim() == "1")
}

pub(crate) fn ethtool_command() -> Option<&'static str> {
    [
        "/usr/sbin/ethtool",
        "/sbin/ethtool",
        "/usr/bin/ethtool",
        "/nix/var/nix/profiles/default/bin/ethtool",
    ]
    .into_iter()
    .find(|path| Path::new(path).is_file())
    .or_else(|| crate::command::command_in_path("ethtool").then_some("ethtool"))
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
        run_cmd_capture("ip", &["-4", "addr", "show"], IP_ADDR_TIMEOUT)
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
        (_, "suspend") => {
            if !host_supports_suspend() {
                return None;
            }
            if crate::sysfs::tool("loginctl").is_some()
                && crate::sysfs::command("loginctl", &["--help"], std::time::Duration::from_secs(1))
                    .is_some_and(|s| {
                        s.lines()
                            .any(|line| line.split_whitespace().next() == Some("suspend"))
                    })
            {
                Some(("loginctl", &["suspend"], "loginctl suspend"))
            } else if crate::sysfs::tool("zzz").is_some() {
                Some(("zzz", &[], "zzz"))
            } else if crate::sysfs::tool("pm-suspend").is_some() {
                Some(("pm-suspend", &[], "pm-suspend"))
            } else if Path::new("/sys/power/state").is_file() {
                Some(("/sys/power/state", &[], "write mem to /sys/power/state"))
            } else {
                None
            }
        }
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
    execute_with_lifetime(
        init, elevated, scheduler, action, delay_secs, dry_run, false,
    )
}

fn execute_with_lifetime(
    init: InitSystem,
    elevated: bool,
    scheduler: &PowerActionScheduler,
    action: &str,
    delay_secs: u64,
    dry_run: bool,
    foreground_suspend: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let norm = action.trim().to_ascii_lowercase();
    let Some((prog, cmd_args, native_cmd)) = native_power_command(init, &norm) else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.power.{norm}"),
            host: "linux".into(),
            reason: if norm == "suspend" {
                "Suspend requires kernel mem support and loginctl, zzz, pm-suspend or permission to write /sys/power/state.".into()
            } else {
                format!(
                    "unsupported power action {} (supported: reboot, shutdown, suspend, cancel)",
                    action
                )
            },
            siblings: vec!["system.power".into()],
        });
    };

    let backend = power_backend_for(init).to_owned();
    let elevation_required = matches!(norm.as_str(), "reboot" | "shutdown" | "cancel")
        || matches!(prog, "zzz" | "pm-suspend" | "/sys/power/state");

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
    if norm == "suspend" && (delay_secs == 0 || foreground_suspend) {
        let started = std::time::Instant::now();
        if delay_secs > 0 {
            std::thread::sleep(std::time::Duration::from_secs(delay_secs));
        }
        run_power_command(prog, cmd_args)?;
        return Ok(NamespaceReceipt {
            namespace: "system.power.suspend".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend,
            elevation_required,
            elapsed_ms: started.elapsed().as_millis() as u64,
            previous: prev.map(|p| json!(p)),
            current: None,
            message: "Suspend request completed.".into(),
            native_action: Some(native_cmd.into()),
            inspect_cmd: Some("s2 get power".into()),
        });
    }
    let scheduled = scheduler.schedule(&norm, delay_secs, native_cmd, move || {
        run_power_command(prog, cmd_args)
    })?;

    Ok(NamespaceReceipt {
        namespace: format!("system.power.{norm}"),
        verb: "run".into(),
        dry_run: false,
        outcome: if scheduler.waits_for_dispatch(delay_secs) {
            "applied"
        } else {
            "scheduled"
        }
        .into(),
        backend,
        elevation_required,
        elapsed_ms: 0,
        previous: prev.map(|p| json!(p)),
        current: Some(json!(scheduled)),
        message: scheduler.description(&scheduled),
        native_action: Some(native_cmd.to_owned()),
        inspect_cmd: Some("s2 get power".into()),
    })
}

fn run_power_command(prog: &str, args: &[&str]) -> Result<(), S2Error> {
    if prog == "/sys/power/state" {
        return fs::OpenOptions::new()
            .write(true)
            .open(prog)
            .and_then(|mut f| std::io::Write::write_all(&mut f, b"mem"))
            .map_err(|e| S2Error::Adapter(e.to_string()));
    }
    let path = crate::sysfs::tool(prog)
        .ok_or_else(|| S2Error::Adapter(format!("Missing power provider {prog}")))?;
    let status = std::process::Command::new(path)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| S2Error::Adapter(e.to_string()))?;
    if status.success() {
        Ok(())
    } else {
        Err(S2Error::Adapter(format!("{prog} failed ({status})")))
    }
}

#[cfg(test)]
mod tests;
