//! Native `#![forbid(unsafe_code)]` FreeBSD package management & whole-machine update
//! orchestration backing:
//! - `system.package.inventory` / `system.package.updates` / `system.package.manager.inventory`
//! - `system.package.refresh` / `upgrade` / `install` / `remove`
//! - `system.update` / `system.update.check` / `system.update.apply`
//!
//! Backed by FreeBSD `pkg(8)`, `freebsd-update(8)`, `freebsd-version(1)`, `/etc/crontab`,
//! and `/etc/periodic.conf`. Zero `unsafe`, zero third-party dependencies beyond workspace
//! crates, and compiles + unit-tests cleanly on both Windows and FreeBSD.

mod adapter;

use crate::cmd::{CMD_TIMEOUT, PROBE_TIMEOUT, command_in_path, run_cmd_capture};
use crate::power::{parse_freebsd_version_reboot, read_power_status};
use s2_engine::{PowerActionScheduler, S2Error, UpdateJobHandle, UpdateJobManager};
use s2_spec::{
    NamespaceReceipt, PackageManagerInfo, PackageParadigm, PackageRecord, SystemUpdateStatus,
    UpdateScope, validate_package_name,
};
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Canonical capability backend identifier for FreeBSD `system.package.*`.
pub const PACKAGES_BACKEND: &str = "freebsd/pkg";

/// Canonical capability backend identifier for FreeBSD `system.update.*`.
pub const UPDATE_BACKEND: &str = "freebsd/pkg+freebsd-update";

const PKG_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const PKG_UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const PKG_ACTION_TIMEOUT: Duration = Duration::from_secs(300);
const FREEBSD_UPDATE_TIMEOUT: Duration = Duration::from_secs(600);

// ============================================================================
// SYSTEM.PACKAGES.MANAGERS — FREEBSD `pkg`
// ============================================================================

/// Builds the detected FreeBSD package manager descriptor list from probed `pkg` metadata.
pub fn build_package_managers(pkg_version: Option<&str>) -> Vec<PackageManagerInfo> {
    let detail = match pkg_version.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ver) => format!("FreeBSD pkg {ver}"),
        None => "FreeBSD pkg (pkgng)".to_owned(),
    };
    vec![PackageManagerInfo {
        name: "pkg".to_owned(),
        paradigm: PackageParadigm::Imperative,
        supports_query: true,
        supports_updates_check: true,
        supports_upgrade: true,
        supports_install_remove: true,
        detail: Some(detail),
    }]
}

/// Detects FreeBSD's native `pkg` package manager (`PackageParadigm::Imperative`).
pub fn detect_package_managers() -> Vec<PackageManagerInfo> {
    let ver = run_cmd_capture("pkg", &["-v"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .and_then(|o| {
            o.stdout_string()
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        });
    build_package_managers(ver.as_deref())
}

// ============================================================================
// SYSTEM.PACKAGES — INSTALLED PACKAGES (`pkg query`)
// ============================================================================

/// Extracts a normalized architecture token from a FreeBSD `pkg` ABI string (`%q`).
///
/// Examples:
/// - `FreeBSD:14:amd64` -> `"amd64"`
/// - `FreeBSD:14:aarch64` -> `"aarch64"`
/// - `FreeBSD:14:*` -> `"any"`
/// - `freebsd:14:x86:64` -> `"amd64"`
pub fn extract_arch_from_abi(abi: &str) -> String {
    let trimmed = abi.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() >= 4
        && parts[parts.len() - 2].eq_ignore_ascii_case("x86")
        && parts[parts.len() - 1] == "64"
    {
        return "amd64".to_owned();
    }
    let last = parts.last().copied().unwrap_or(trimmed).trim();
    match last {
        "" => String::new(),
        "*" => "any".to_owned(),
        other => other.to_owned(),
    }
}

/// Pure parser for `pkg query "%n\t%v\t%q\t%c\t%a"` output.
///
/// - `%a == "0"` -> `origin = "explicit"`
/// - `%a == "1"` -> `origin = "dependency"`
/// - `arch` extracted from ABI `%q`
/// - `id` formatted as `"pkg:<name>"`
pub fn parse_pkg_query(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }

        let name = parts[0].trim();
        let version = parts[1].trim();
        if name.is_empty() || version.is_empty() {
            continue;
        }

        let abi = parts.get(2).copied().unwrap_or("");
        let (summary, auto_flag) = if parts.len() >= 5 {
            let auto_tok = parts[parts.len() - 1].trim();
            let comment = parts[3..parts.len() - 1]
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (comment, auto_tok)
        } else {
            let comment = parts.get(3).copied().unwrap_or("").trim().to_owned();
            (comment, "")
        };

        let origin = match auto_flag {
            "0" => "explicit".to_owned(),
            "1" => "dependency".to_owned(),
            _ => "system".to_owned(),
        };

        records.push(PackageRecord {
            id: format!("pkg:{name}"),
            name: name.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: "pkg".to_owned(),
            arch: extract_arch_from_abi(abi),
            summary,
            update_available: false,
            security: false,
            origin,
        });
    }
    records.sort_by(|a, b| a.name.cmp(&b.name));
    records
}

/// Enumerates installed FreeBSD software packages via `pkg query "%n\t%v\t%q\t%c\t%a"`.
pub fn list_installed_packages() -> Result<Vec<PackageRecord>, S2Error> {
    let out = run_cmd_capture("pkg", &["query", "%n\t%v\t%q\t%c\t%a"], PKG_QUERY_TIMEOUT).map_err(
        |err| S2Error::CapabilityUnavailable {
            namespace: "system.package.inventory".into(),
            host: "freebsd".into(),
            reason: format!("FreeBSD `pkg` query unavailable: {err}"),
            siblings: vec!["system.package.manager.inventory".into()],
        },
    )?;

    if !out.success {
        let stderr = out.stderr_string();
        let detail = stderr.trim();
        return Err(S2Error::Adapter(format!(
            "`pkg query` exited with {:?}: {}",
            out.exit_code,
            if detail.is_empty() {
                "unknown error"
            } else {
                detail
            }
        )));
    }

    Ok(parse_pkg_query(&out.stdout_string()))
}

// ============================================================================
// SYSTEM.PACKAGES.UPDATES — PENDING UPDATES (`pkg version -vRL=` / `pkg upgrade -n`)
// ============================================================================

fn extract_available_version_from_parens(detail: &str) -> Option<String> {
    let open = detail.find('(')?;
    let close_rel = detail[open + 1..].find(')')?;
    let inside = &detail[open + 1..open + 1 + close_rel];
    let lower = inside.to_ascii_lowercase();
    let idx = lower.find("has ")?;
    let ver = inside[idx + 4..].trim();
    if ver.is_empty() {
        None
    } else {
        Some(ver.to_owned())
    }
}

/// Pure parser for `pkg version -vRL=` output.
///
/// Only `<` ("needs updating") entries are returned, extracting `name`, current `version`
/// (split on the final `-` per FreeBSD `PKGNAME-PKGVERSION` rules), `available_version`,
/// and `update_available: true`.
pub fn parse_pkg_version_updates(output: &str) -> Vec<PackageRecord> {
    let mut updates = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut iter = line.split_whitespace();
        let Some(pkg_full) = iter.next() else {
            continue;
        };
        let Some(cmp_sym) = iter.next() else {
            continue;
        };
        if cmp_sym != "<" {
            continue;
        }

        let Some((name, current_version)) = pkg_full.rsplit_once('-') else {
            continue;
        };
        if name.is_empty() || current_version.is_empty() {
            continue;
        }

        let rest: String = iter.collect::<Vec<_>>().join(" ");
        let available_version = extract_available_version_from_parens(&rest);
        let summary = match available_version.as_deref() {
            Some(avail) => format!("Upgrade available: {current_version} -> {avail}"),
            None => "Upgrade available".to_owned(),
        };

        updates.push(PackageRecord {
            id: format!("pkg:{name}"),
            name: name.to_owned(),
            version: current_version.to_owned(),
            available_version,
            manager: "pkg".to_owned(),
            arch: String::new(),
            summary,
            update_available: true,
            security: false,
            origin: "repo".to_owned(),
        });
    }
    updates.sort_by(|a, b| a.name.cmp(&b.name));
    updates
}

/// Pure parser for `pkg upgrade -n` (dry-run) output extracting entries under
/// `Installed packages to be UPGRADED:`.
pub fn parse_pkg_upgrade_dry_run(output: &str) -> Vec<PackageRecord> {
    let mut updates = Vec::new();
    let mut in_upgraded_section = false;

    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            in_upgraded_section = false;
            continue;
        }

        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            in_upgraded_section = trimmed.starts_with("Installed packages to be UPGRADED:");
            continue;
        }

        if !in_upgraded_section {
            continue;
        }

        // Expected format: `\topenssl: 3.0.15_1,1 -> 3.0.15_2,1 [FreeBSD]`
        let Some((raw_name, raw_versions)) = trimmed.split_once(':') else {
            continue;
        };
        let name = raw_name.trim();
        if name.is_empty() {
            continue;
        }

        let Some((raw_cur, raw_avail)) = raw_versions.split_once("->") else {
            continue;
        };
        let current_version = raw_cur.trim();
        let avail_trimmed = raw_avail.trim();
        if current_version.is_empty() || avail_trimmed.is_empty() {
            continue;
        }

        let mut avail_parts = avail_trimmed.split_whitespace();
        let Some(avail_ver) = avail_parts.next() else {
            continue;
        };
        let repo_origin = avail_parts
            .next()
            .and_then(|tok| tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("repo");

        updates.push(PackageRecord {
            id: format!("pkg:{name}"),
            name: name.to_owned(),
            version: current_version.to_owned(),
            available_version: Some(avail_ver.to_owned()),
            manager: "pkg".to_owned(),
            arch: String::new(),
            summary: format!("Upgrade available: {current_version} -> {avail_ver}"),
            update_available: true,
            security: false,
            origin: repo_origin.to_owned(),
        });
    }

    updates.sort_by(|a, b| a.name.cmp(&b.name));
    updates
}

/// Lists pending FreeBSD package updates strictly read-only via `pkg version -vRL= -U`
/// (falling back to `pkg version -vRL=` or `pkg upgrade -n -U`).
pub fn list_package_updates() -> Result<Vec<PackageRecord>, S2Error> {
    // Prefer `-U` (no-repo-update) first so read-only calls work even without root privileges.
    match run_cmd_capture("pkg", &["version", "-vRL=", "-U"], PKG_UPDATE_CHECK_TIMEOUT) {
        Ok(out) if out.success => return Ok(parse_pkg_version_updates(&out.stdout_string())),
        Ok(_) => {}
        Err(err) => {
            return Err(S2Error::CapabilityUnavailable {
                namespace: "system.package.updates".into(),
                host: "freebsd".into(),
                reason: format!("FreeBSD `pkg` update check unavailable: {err}"),
                siblings: vec![
                    "system.package.inventory".into(),
                    "system.package.manager.inventory".into(),
                ],
            });
        }
    }

    if let Ok(out) = run_cmd_capture("pkg", &["version", "-vRL="], PKG_UPDATE_CHECK_TIMEOUT)
        && out.success
    {
        return Ok(parse_pkg_version_updates(&out.stdout_string()));
    }

    let fallback = run_cmd_capture("pkg", &["upgrade", "-n", "-U"], PKG_UPDATE_CHECK_TIMEOUT)
        .map_err(|err| S2Error::Adapter(format!("`pkg upgrade -n -U` failed: {err}")))?;
    if !fallback.success {
        let stderr = fallback.stderr_string();
        let detail = stderr.trim();
        return Err(S2Error::Adapter(format!(
            "`pkg` pending updates check failed ({:?}): {}",
            fallback.exit_code,
            if detail.is_empty() {
                "repository catalogue unavailable"
            } else {
                detail
            }
        )));
    }
    Ok(parse_pkg_upgrade_dry_run(&fallback.stdout_string()))
}

// ============================================================================
// SYSTEM.PACKAGES.{REFRESH,UPGRADE,INSTALL,REMOVE} — PACKAGE ACTIONS
// ============================================================================

/// Executes or dry-run plans a FreeBSD `pkg` action (`refresh`, `upgrade`, `install`, `remove`)
/// with strict package name validation and upfront elevation checks on live mutations.
pub fn execute_package_action(
    elevated: bool,
    action: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let norm = action.trim().to_ascii_lowercase();
    let (pkg_arg, cmd_args, native_action, inspect_cmd): (
        Option<String>,
        Vec<String>,
        String,
        &'static str,
    ) = match norm.as_str() {
        "refresh" => (
            None,
            vec!["update".into()],
            "pkg update".into(),
            "s2 package.updates",
        ),
        "upgrade" => (
            None,
            vec!["upgrade".into(), "-y".into()],
            "pkg upgrade -y".into(),
            "s2 package.updates",
        ),
        "install" => {
            let invalid = |message| S2Error::Parse {
                message,
                hint: "Example: `s2 run package.install ripgrep --dry-run`.".into(),
            };
            if args.is_empty() {
                return Err(invalid("missing package name".into()));
            }
            let names = args
                .iter()
                .map(|s| validate_package_name(s).map_err(invalid))
                .collect::<Result<Vec<_>, _>>()?;
            let pkg = names.join(" ");
            let native = format!("pkg install -y {pkg}");
            let mut command = vec!["install".into(), "-y".into()];
            command.extend(names);
            (Some(pkg), command, native, "s2 package.inventory")
        }
        "remove" => {
            let raw = args.first().map(String::as_str).unwrap_or("");
            let pkg = validate_package_name(raw).map_err(|message| S2Error::Parse {
                message,
                hint: "Example: `s2 run package.remove ripgrep --dry-run`.".into(),
            })?;
            let native = format!("pkg delete -y {pkg}");
            (
                Some(pkg.clone()),
                vec!["delete".into(), "-y".into(), pkg],
                native,
                "s2 package.inventory",
            )
        }
        other => {
            return Err(S2Error::CapabilityUnavailable {
                namespace: format!("system.package.{other}"),
                host: "freebsd".into(),
                reason: format!("unsupported FreeBSD package action `{other}`"),
                siblings: vec![
                    "system.package.refresh".into(),
                    "system.package.upgrade".into(),
                    "system.package.install".into(),
                    "system.package.remove".into(),
                ],
            });
        }
    };

    let namespace = format!("system.package.{norm}");

    if dry_run {
        let mut preview = String::new();
        if norm == "install" {
            preview.push_str(" Review size and dependencies with pkg install -n -U ");
            preview.push_str(&args.join(" "));
            preview.push('.');
            #[cfg(target_os = "freebsd")]
            {
                let mut plan = vec!["install", "-n", "-U"];
                plan.extend(args.iter().map(String::as_str));
                // pkg exits 1 for a declined transaction under -n, even with a complete plan.
                // Accept only a positive transaction summary and never apply this rule to writes.
                if let Ok(out) = run_cmd_capture("pkg", &plan, PKG_UPDATE_CHECK_TIMEOUT)
                    && (out.success
                        || (out.exit_code == Some(1)
                            && out.stderr.is_empty()
                            && out.stdout_string().lines().any(|line| {
                                line.starts_with("Number of packages to be installed:")
                            })))
                {
                    for line in out
                        .stdout_string()
                        .lines()
                        .filter(|line| {
                            line.starts_with("Number of packages")
                                || line.contains("more space")
                                || line.contains("to be downloaded")
                        })
                        .take(6)
                    {
                        preview.push(' ');
                        preview.push_str(line.trim());
                    }
                }
            }
        }
        return Ok(NamespaceReceipt {
            namespace,
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: PACKAGES_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({
                "action": norm,
                "package": pkg_arg,
                "native_action": native_action,
            })),
            message: format!(
                "Dry-run plan: would execute `{native_action}` via FreeBSD pkg (requires elevation).{preview}"
            ),
            native_action: Some(native_action),
            inspect_cmd: Some(inspect_cmd.into()),
        });
    }

    if !elevated {
        return Ok(NamespaceReceipt {
            namespace,
            verb: "run".into(),
            dry_run: false,
            outcome: "elevation_required".into(),
            backend: PACKAGES_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: None,
            message: format!(
                "Elevation required: run as root or via sudo/doas to execute `{native_action}`."
            ),
            native_action: Some(native_action),
            inspect_cmd: Some(inspect_cmd.into()),
        });
    }

    let started = Instant::now();
    let arg_refs: Vec<&str> = cmd_args.iter().map(String::as_str).collect();
    let out = run_cmd_capture("pkg", &arg_refs, PKG_ACTION_TIMEOUT)
        .map_err(|err| S2Error::Adapter(format!("`{native_action}` failed: {err}")))?;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let stdout_tail = tail_lines(&out.stdout_string(), 10);
    let stderr_tail = tail_lines(&out.stderr_string(), 6);

    if out.success {
        Ok(NamespaceReceipt {
            namespace,
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: PACKAGES_BACKEND.into(),
            elevation_required: true,
            elapsed_ms,
            previous: None,
            current: Some(json!({
                "action": norm,
                "package": pkg_arg,
                "exit_code": out.exit_code,
                "output_tail": stdout_tail,
            })),
            message: format!("Executed `{native_action}` successfully."),
            native_action: Some(native_action),
            inspect_cmd: Some(inspect_cmd.into()),
        })
    } else {
        let err_hint = stderr_tail
            .last()
            .or_else(|| stdout_tail.last())
            .cloned()
            .unwrap_or_else(|| "non-zero exit status".into());
        Ok(NamespaceReceipt {
            namespace,
            verb: "run".into(),
            dry_run: false,
            outcome: "failed".into(),
            backend: PACKAGES_BACKEND.into(),
            elevation_required: true,
            elapsed_ms,
            previous: None,
            current: Some(json!({
                "action": norm,
                "package": pkg_arg,
                "exit_code": out.exit_code,
                "output_tail": stdout_tail,
                "stderr_tail": stderr_tail,
            })),
            message: format!(
                "`{native_action}` failed (exit {:?}): {err_hint}",
                out.exit_code
            ),
            native_action: Some(native_action),
            inspect_cmd: Some(inspect_cmd.into()),
        })
    }
}

fn tail_lines(text: &str, max_lines: usize) -> Vec<String> {
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if lines.len() > max_lines {
        lines[lines.len() - max_lines..].to_vec()
    } else {
        lines
    }
}

// ============================================================================
// SYSTEM.UPDATE — WHOLE-MACHINE STATUS, CHECK, AND ASYNC RUN
// ============================================================================

/// Pure parser inspecting FreeBSD `/etc/crontab` and `/etc/periodic.conf` contents for
/// automated `freebsd-update cron` or `pkg` periodic configuration.
///
/// Returns `(auto_update_enabled, auto_update_schedule)`:
/// - `Some(true)` if an active (uncommented) `freebsd-update cron`, `pkg upgrade`, or
///   enabled `pkg`/`freebsd_update` periodic entry (`="YES"`) is configured.
/// - `Some(false)` if at least one config file was present/readable with no automated entries.
/// - `None` if neither file could be read (e.g. non-FreeBSD host or restricted permissions).
pub fn parse_freebsd_auto_update_config(
    crontab: Option<&str>,
    periodic_conf: Option<&str>,
) -> (Option<bool>, Option<String>) {
    if crontab.is_none() && periodic_conf.is_none() {
        return (None, None);
    }

    let mut schedules = Vec::new();

    if let Some(text) = crontab {
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            let is_freebsd_update_cron = lower.contains("freebsd-update") && lower.contains("cron");
            let is_pkg_upgrade_cron =
                (lower.contains("pkg ") || lower.contains("/pkg ")) && lower.contains("upgrade");
            if is_freebsd_update_cron || is_pkg_upgrade_cron {
                let compact = line.split_whitespace().collect::<Vec<_>>().join(" ");
                schedules.push(format!("crontab: {compact}"));
            }
        }
    }

    if let Some(text) = periodic_conf {
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // Strip inline comments outside quotes conservatively.
            let effective = line.split('#').next().unwrap_or(line).trim();
            let Some((raw_key, raw_val)) = effective.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            let val = raw_val.trim().trim_matches('"').trim_matches('\'').trim();
            let key_low = key.to_ascii_lowercase();
            let relevant_key = (key_low.contains("pkg") || key_low.contains("freebsd_update"))
                && key_low.ends_with("_enable");
            if relevant_key && val.eq_ignore_ascii_case("yes") {
                schedules.push(format!("periodic.conf: {key}=YES"));
            }
        }
    }

    if schedules.is_empty() {
        (Some(false), None)
    } else {
        (Some(true), Some(schedules.join("; ")))
    }
}

fn read_optional_config_file(path: &str) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// Reads FreeBSD whole-machine update status:
/// - Checks `/etc/crontab` and `/etc/periodic.conf` (+ `/etc/periodic.conf.local`)
/// - Reports tracks `["os", "packages"]`, pending package count, `pending_security_count: 0`,
///   `pending_firmware_count: 0`
/// - Reuses [`read_power_status`] for kernel/userland `reboot_required`
/// - Attaches any active or most-recent [`UpdateJobManager`] snapshot.
pub fn read_system_update_status(
    power_scheduler: &PowerActionScheduler,
    job_mgr: &UpdateJobManager,
) -> SystemUpdateStatus {
    let crontab = read_optional_config_file("/etc/crontab");
    let periodic_main = read_optional_config_file("/etc/periodic.conf");
    let periodic_local = read_optional_config_file("/etc/periodic.conf.local");
    let combined_periodic = match (periodic_main, periodic_local) {
        (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    let (auto_update_enabled, auto_update_schedule) =
        parse_freebsd_auto_update_config(crontab.as_deref(), combined_periodic.as_deref());

    let power = read_power_status(power_scheduler);
    let pending_updates = list_package_updates();
    let pending_software_count = pending_updates.as_ref().ok().map(|rows| rows.len() as u32);
    let active_job = job_mgr.snapshot();

    let reboot_required =
        power.reboot_required || active_job.as_ref().is_some_and(|j| j.reboot_required);

    let (state, last_run_at_ms, last_outcome) = match &active_job {
        Some(job) if job.finished_at_ms.is_none() => (
            job.state.clone(),
            Some(job.started_at_ms),
            "running".to_owned(),
        ),
        Some(job) => {
            let outcome = if job.error.is_some() || job.state == "failed" {
                "failed".to_owned()
            } else {
                "ok".to_owned()
            };
            let st = if reboot_required {
                "reboot_required".to_owned()
            } else {
                "idle".to_owned()
            };
            (st, job.finished_at_ms, outcome)
        }
        None => {
            let st = if reboot_required {
                "reboot_required".to_owned()
            } else {
                "idle".to_owned()
            };
            (st, None, "unknown".to_owned())
        }
    };

    let detail = if let Err(error) = pending_updates {
        Some(format!(
            "Software count unknown. Check pkg repositories. {error}"
        ))
    } else if !power.reboot_reasons.is_empty() {
        Some(power.reboot_reasons.join("; "))
    } else if let Some(pending_software_count @ 1..) = pending_software_count {
        Some(format!(
            "{pending_software_count} FreeBSD package update(s) available via `pkg`"
        ))
    } else {
        Some("FreeBSD `pkg` + `freebsd-update` orchestrator ready".to_owned())
    };

    SystemUpdateStatus {
        auto_update_enabled,
        auto_update_schedule,
        state: if pending_software_count.is_none() && state == "idle" {
            "unknown".into()
        } else {
            state
        },
        last_run_at_ms,
        last_outcome,
        tracks: vec!["os".to_owned(), "packages".to_owned()],
        pending_software_count,
        pending_security_count: 0,
        pending_firmware_count: 0,
        firmware_updates: Vec::new(),
        reboot_required,
        supports_run: true,
        detail,
        active_job,
    }
}

/// Runs a read-only FreeBSD package update check (`pkg version -vRL=`) or returns a dry-run plan.
pub fn execute_system_update_check(dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let native_action = "pkg version -vRL=".to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.update.check".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: UPDATE_BACKEND.into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({
                "tracks": ["os", "packages"],
                "native_action": native_action,
            })),
            message:
                "Dry-run plan: would run read-only FreeBSD package update check via `pkg version -vRL=`."
                    .into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get update".into()),
        });
    }

    let started = Instant::now();
    let updates = list_package_updates()?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let pending_count = updates.len() as u32;
    let preview_names: Vec<String> = updates.iter().take(12).map(|p| p.name.clone()).collect();

    Ok(NamespaceReceipt {
        namespace: "system.update.check".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: UPDATE_BACKEND.into(),
        elevation_required: false,
        elapsed_ms,
        previous: None,
        current: Some(json!({
            "pending_software_count": pending_count,
            "pending_security_count": 0,
            "pending_firmware_count": 0,
            "packages_preview": preview_names,
        })),
        message: format!(
            "Checked FreeBSD software updates via `pkg version -vRL=`: {pending_count} package update(s) pending."
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get update".into()),
    })
}

fn run_streaming_command(
    program: &str,
    args: &[&str],
    env_vars: &[(&str, &str)],
    timeout: Duration,
    handle: &UpdateJobHandle,
) -> Result<(bool, Option<String>), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env_vars {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let last_err_line: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let out_handle = {
        let log_handle = handle.clone();
        thread::spawn(move || {
            if let Some(pipe) = stdout_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        log_handle.push_log(trimmed);
                    }
                }
            }
        })
    };

    let err_handle = {
        let log_handle = handle.clone();
        let err_slot = Arc::clone(&last_err_line);
        thread::spawn(move || {
            if let Some(pipe) = stderr_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        log_handle.push_log(trimmed);
                        let mut guard = err_slot
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        *guard = Some(trimmed.to_owned());
                    }
                }
            }
        })
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(format!(
                        "`{program}` timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!("failed waiting for `{program}`: {e}"));
            }
        }
    };

    let _ = out_handle.join();
    let _ = err_handle.join();

    let last_err = last_err_line
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();

    Ok((status.success(), last_err))
}

fn check_kernel_userland_reboot_required() -> bool {
    let kernel = run_cmd_capture("freebsd-version", &["-k"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout_string());
    let userland = run_cmd_capture("freebsd-version", &["-u"], PROBE_TIMEOUT)
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout_string());
    let (needed, _) = parse_freebsd_version_reboot(kernel.as_deref(), userland.as_deref());
    needed
}

fn freebsd_update_available() -> bool {
    command_in_path("freebsd-update") || Path::new("/usr/sbin/freebsd-update").is_file()
}

/// Plans (`dry_run = true`) or launches an asynchronous FreeBSD whole-machine update job via
/// [`UpdateJobManager`]:
/// - Checks upfront elevation for `!dry_run`.
/// - Executes `pkg upgrade -y` streaming output to [`UpdateJobHandle`].
/// - For `UpdateScope::All | UpdateScope::Security`, also runs best-effort
///   `freebsd-update fetch install --not-running-from-cron` when non-interactive.
pub fn execute_system_update_run(
    elevated: bool,
    job_mgr: &UpdateJobManager,
    scope: UpdateScope,
    auto_reboot: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if scope == UpdateScope::Firmware {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.apply".into(),
            host: "freebsd".into(),
            reason: "firmware capsule updates (`scope=firmware`) are not supported on FreeBSD; use `scope=all`, `scope=software`, or `scope=security`".into(),
            siblings: vec!["system.update".into(), "system.update.check".into()],
        });
    }

    let include_os_track = matches!(scope, UpdateScope::All | UpdateScope::Security);
    let (native_action, tracks): (String, Vec<&'static str>) = if include_os_track {
        (
            "pkg upgrade -y && freebsd-update fetch install --not-running-from-cron".into(),
            vec!["packages", "os"],
        )
    } else {
        ("pkg upgrade -y".into(), vec!["packages"])
    };

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.update.apply".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: UPDATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: job_mgr
                .snapshot()
                .as_ref()
                .and_then(|s| serde_json::to_value(s).ok()),
            current: Some(json!({
                "scope": scope.as_str(),
                "auto_reboot": auto_reboot,
                "tracks": tracks,
                "native_action": native_action,
            })),
            message: format!(
                "Dry-run plan: would start async FreeBSD update job (scope={}, reboot={}) via `{native_action}` (requires elevation).",
                scope.as_str(),
                if auto_reboot { "if_needed" } else { "never" }
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 watch update".into()),
        });
    }

    if !elevated {
        return Ok(NamespaceReceipt {
            namespace: "system.update.apply".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "elevation_required".into(),
            backend: UPDATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: job_mgr
                .snapshot()
                .as_ref()
                .and_then(|s| serde_json::to_value(s).ok()),
            current: None,
            message: format!(
                "Elevation required: run as root or via sudo/doas to execute `{native_action}`."
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get update".into()),
        });
    }

    let initial_phase = "Starting FreeBSD `pkg upgrade -y`";
    let start_res = job_mgr.start_job(scope, initial_phase, move |handle| {
        handle.set_phase("applying", "Upgrading FreeBSD packages (`pkg upgrade -y`)", Some(20));
        handle.push_log("$ pkg upgrade -y");

        let pkg_env = [("ASSUME_ALWAYS_YES", "yes"), ("PAGER", "cat")];
        match run_streaming_command(
            "pkg",
            &["upgrade", "-y"],
            &pkg_env,
            PKG_ACTION_TIMEOUT,
            &handle,
        ) {
            Ok((true, _)) => {
                handle.push_log("FreeBSD package upgrade (`pkg upgrade -y`) finished.");
                handle.set_phase("applying", "FreeBSD package upgrade completed", Some(60));
            }
            Ok((false, last_err)) => {
                let reason = last_err.unwrap_or_else(|| "non-zero exit code".into());
                handle.finish_err(format!("`pkg upgrade -y` failed: {reason}"));
                return;
            }
            Err(e) => {
                handle.finish_err(format!("`pkg upgrade -y` failed: {e}"));
                return;
            }
        }

        if include_os_track {
            if freebsd_update_available() {
                handle.set_phase(
                    "applying",
                    "Applying FreeBSD OS patches (`freebsd-update fetch install --not-running-from-cron`)",
                    Some(70),
                );
                handle.push_log("$ freebsd-update fetch install --not-running-from-cron");

                let os_env = [("PAGER", "cat")];
                match run_streaming_command(
                    "freebsd-update",
                    &["fetch", "install", "--not-running-from-cron"],
                    &os_env,
                    FREEBSD_UPDATE_TIMEOUT,
                    &handle,
                ) {
                    Ok((true, _)) => {
                        handle.push_log("`freebsd-update` completed successfully.");
                    }
                    Ok((false, last_err)) => {
                        let detail = last_err
                            .unwrap_or_else(|| "no OS updates installed or unsupported host".into());
                        handle.push_log(format!(
                            "`freebsd-update` best-effort notice: {detail}"
                        ));
                    }
                    Err(e) => {
                        handle.push_log(format!(
                            "`freebsd-update` best-effort skipped: {e}"
                        ));
                    }
                }
            } else {
                handle.push_log("`freebsd-update` binary not found; skipped OS patch track.");
            }
        }

        handle.set_phase(
            "applying",
            "Verifying kernel/userland reboot status",
            Some(92),
        );
        let reboot_required = check_kernel_userland_reboot_required();

        if reboot_required && auto_reboot {
            handle.push_log(
                "Reboot required and `reboot=if_needed` requested; executing `shutdown -r now` in 5s.",
            );
            thread::sleep(Duration::from_secs(5));
            if run_cmd_capture("shutdown", &["-r","now"], CMD_TIMEOUT).is_ok_and(|out|out.success) {
                handle.finish_ok("Update completed and reboot requested",true);
            } else { handle.finish_err("Update completed but reboot request failed"); }
        } else if reboot_required {
            handle.finish_ok(
                "Update completed; reboot required to activate updated kernel",
                true,
            );
        } else {
            handle.finish_ok("FreeBSD system update completed", false);
        }
    });

    match start_res {
        Ok(snap) => Ok(NamespaceReceipt {
            namespace: "system.update.apply".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: if snap.error.is_some() {
                "failed"
            } else if snap.finished_at_ms.is_some() {
                "applied"
            } else {
                "started"
            }
            .into(),
            backend: UPDATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: serde_json::to_value(&snap).ok(),
            message: if let Some(error) = &snap.error {
                format!("Update {} failed. {error}", snap.job_id)
            } else if snap.finished_at_ms.is_some() {
                snap.phase.clone()
            } else {
                format!(
                    "Started update {}. Follow it on this service with watch update.",
                    snap.job_id
                )
            },
            native_action: Some(native_action),
            inspect_cmd: Some("s2 watch update".into()),
        }),
        Err(active) => Ok(NamespaceReceipt {
            namespace: "system.update.apply".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "already_running".into(),
            backend: UPDATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: serde_json::to_value(&active).ok(),
            current: serde_json::to_value(&active).ok(),
            message: format!(
                "FreeBSD update job `{}` is already running (state={}, phase={}); follow progress with `s2 watch update`.",
                active.job_id, active.state, active.phase
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 watch update".into()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FreeBsdAdapter;
    use crate::probe::FreeBsdNamespaceProbe;
    use s2_engine::SystemAdapter;

    const PKG_QUERY_FIXTURE: &str = "\
pkg\t1.21.3\tFreeBSD:14:amd64\tPackage manager\t0
openssl\t3.0.15_1,1\tFreeBSD:14:amd64\tTLS and crypto library\t0
ca_root_nss\t3.106\tFreeBSD:14:*\tRoot certificate bundle from the Mozilla Project\t1
ripgrep\t14.1.0_2\tfreebsd:14:x86:64\tCommand line search tool\t0
libnghttp2\t1.64.0\tFreeBSD:14:aarch64\tHTTP/2.0 C Library\twith tab\t1
malformed-single-col
";

    const PKG_VERSION_FIXTURE: &str = "\
curl-8.10.1                        <   needs updating (remote has 8.11.0)
openssl-3.0.15_1,1                 <   needs updating (remote has 3.0.15_2,1)
py311-urllib3-1.26.19,1            <   needs updating (remote has 1.26.20_1,1)
my-local-pkg-1.0                   ?   orphaned: misc/my-local-pkg
newer-pkg-2.0                      >   succeeds remote (remote has 1.9)
uptodate-pkg-1.0                   =   up-to-date with remote
broken-pkg-1.0                     !   Comparison failed
";

    const PKG_UPGRADE_DRY_RUN_FIXTURE: &str = "\
Updating FreeBSD repository catalogue...
FreeBSD repository is up to date.
All repositories are up to date.
Checking for upgrades (4 candidates): 100%
Processing candidates (4 candidates): 100%
The following 4 package(s) will be affected (of 0 checked):

New packages to be INSTALLED:
\tlibnghttp2: 1.64.0

Installed packages to be UPGRADED:
\tcurl: 8.10.1 -> 8.11.0
\topenssl: 3.0.15_1,1 -> 3.0.15_2,1 [FreeBSD]
\tpy311-urllib3: 1.26.19,1 -> 1.26.20_1,1 [FreeBSD-kmods]

Installed packages to be REINSTALLED:
\tpkg-1.21.3 (ABI changed)

Number of packages to be installed: 1
Number of packages to be upgraded: 3
";

    #[test]
    fn pkg_query_parser_extracts_id_arch_origin_and_handles_tabs() {
        let pkgs = parse_pkg_query(PKG_QUERY_FIXTURE);
        assert_eq!(pkgs.len(), 5);

        let ca = pkgs.iter().find(|p| p.name == "ca_root_nss").unwrap();
        assert_eq!(ca.id, "pkg:ca_root_nss");
        assert_eq!(ca.version, "3.106");
        assert_eq!(ca.arch, "any");
        assert_eq!(ca.origin, "dependency");
        assert_eq!(ca.manager, "pkg");
        assert!(!ca.update_available);

        let ssl = pkgs.iter().find(|p| p.name == "openssl").unwrap();
        assert_eq!(ssl.id, "pkg:openssl");
        assert_eq!(ssl.version, "3.0.15_1,1");
        assert_eq!(ssl.arch, "amd64");
        assert_eq!(ssl.origin, "explicit");
        assert_eq!(ssl.summary, "TLS and crypto library");

        let rg = pkgs.iter().find(|p| p.name == "ripgrep").unwrap();
        assert_eq!(rg.arch, "amd64");
        assert_eq!(rg.origin, "explicit");

        let ng = pkgs.iter().find(|p| p.name == "libnghttp2").unwrap();
        assert_eq!(ng.arch, "aarch64");
        assert_eq!(ng.origin, "dependency");
        assert_eq!(ng.summary, "HTTP/2.0 C Library with tab");
    }

    #[test]
    fn pkg_version_updates_parser_extracts_only_outdated_packages() {
        let updates = parse_pkg_version_updates(PKG_VERSION_FIXTURE);
        assert_eq!(updates.len(), 3);

        let curl = updates.iter().find(|p| p.name == "curl").unwrap();
        assert_eq!(curl.id, "pkg:curl");
        assert_eq!(curl.version, "8.10.1");
        assert_eq!(curl.available_version.as_deref(), Some("8.11.0"));
        assert!(curl.update_available);
        assert_eq!(curl.manager, "pkg");

        let ssl = updates.iter().find(|p| p.name == "openssl").unwrap();
        assert_eq!(ssl.version, "3.0.15_1,1");
        assert_eq!(ssl.available_version.as_deref(), Some("3.0.15_2,1"));

        let urllib = updates.iter().find(|p| p.name == "py311-urllib3").unwrap();
        assert_eq!(urllib.id, "pkg:py311-urllib3");
        assert_eq!(urllib.version, "1.26.19,1");
        assert_eq!(urllib.available_version.as_deref(), Some("1.26.20_1,1"));
        assert!(urllib.update_available);
    }

    #[test]
    fn pkg_upgrade_dry_run_parser_handles_upgraded_section_and_repo_tags() {
        let updates = parse_pkg_upgrade_dry_run(PKG_UPGRADE_DRY_RUN_FIXTURE);
        assert_eq!(updates.len(), 3);

        let curl = updates.iter().find(|p| p.name == "curl").unwrap();
        assert_eq!(curl.version, "8.10.1");
        assert_eq!(curl.available_version.as_deref(), Some("8.11.0"));
        assert_eq!(curl.origin, "repo");
        assert!(curl.update_available);

        let ssl = updates.iter().find(|p| p.name == "openssl").unwrap();
        assert_eq!(ssl.version, "3.0.15_1,1");
        assert_eq!(ssl.available_version.as_deref(), Some("3.0.15_2,1"));
        assert_eq!(ssl.origin, "FreeBSD");

        let urllib = updates.iter().find(|p| p.name == "py311-urllib3").unwrap();
        assert_eq!(urllib.version, "1.26.19,1");
        assert_eq!(urllib.available_version.as_deref(), Some("1.26.20_1,1"));
        assert_eq!(urllib.origin, "FreeBSD-kmods");

        // Up-to-date output yields empty vec
        assert!(parse_pkg_upgrade_dry_run("Your packages are up to date.\n").is_empty());
    }

    #[test]
    fn auto_update_config_parser_detects_crontab_and_periodic_honestly() {
        assert_eq!(parse_freebsd_auto_update_config(None, None), (None, None));

        let commented_crontab = "# 0 3 * * * root freebsd-update cron\n";
        let disabled_periodic = "daily_status_security_pkgaudit_enable=\"NO\"\n";
        assert_eq!(
            parse_freebsd_auto_update_config(Some(commented_crontab), Some(disabled_periodic)),
            (Some(false), None)
        );

        let active_crontab = "0 3 * * * root /usr/sbin/freebsd-update cron\n";
        let (enabled, sched) =
            parse_freebsd_auto_update_config(Some(active_crontab), Some(disabled_periodic));
        assert_eq!(enabled, Some(true));
        assert!(
            sched
                .as_deref()
                .unwrap()
                .contains("crontab: 0 3 * * * root /usr/sbin/freebsd-update cron")
        );

        let enabled_periodic = "daily_status_security_pkgaudit_enable=\"YES\"\n";
        let (enabled_p, sched_p) =
            parse_freebsd_auto_update_config(Some(commented_crontab), Some(enabled_periodic));
        assert_eq!(enabled_p, Some(true));
        assert_eq!(
            sched_p.as_deref(),
            Some("periodic.conf: daily_status_security_pkgaudit_enable=YES")
        );
    }

    #[test]
    fn package_actions_validate_names_and_enforce_dry_run_and_elevation() {
        let several = execute_package_action(
            false,
            "install",
            &["ffmpeg".into(), "smartmontools".into()],
            true,
        )
        .unwrap();
        assert_eq!(
            several.native_action.as_deref(),
            Some("pkg install -y ffmpeg smartmontools")
        );
        assert!(
            execute_package_action(false, "install", &["ffmpeg".into(), "-f".into()], true)
                .is_err()
        );
        // Dry-run plans across all 4 actions
        let refresh = execute_package_action(false, "refresh", &[], true).unwrap();
        assert_eq!(refresh.outcome, "planned_dry_run");
        assert_eq!(refresh.native_action.as_deref(), Some("pkg update"));

        let upgrade = execute_package_action(false, "upgrade", &[], true).unwrap();
        assert_eq!(upgrade.outcome, "planned_dry_run");
        assert_eq!(upgrade.native_action.as_deref(), Some("pkg upgrade -y"));

        let install = execute_package_action(false, "install", &["ripgrep".into()], true).unwrap();
        assert_eq!(install.outcome, "planned_dry_run");
        assert_eq!(
            install.native_action.as_deref(),
            Some("pkg install -y ripgrep")
        );

        let remove = execute_package_action(false, "remove", &["ripgrep".into()], true).unwrap();
        assert_eq!(remove.outcome, "planned_dry_run");
        assert_eq!(
            remove.native_action.as_deref(),
            Some("pkg delete -y ripgrep")
        );

        // Live unprivileged call returns upfront elevation_required without mutating
        let unpriv = execute_package_action(false, "install", &["ripgrep".into()], false).unwrap();
        assert_eq!(unpriv.outcome, "elevation_required");
        assert!(unpriv.elevation_required);
        assert!(!unpriv.dry_run);

        // Shell injection and missing package name rejected before execution
        assert!(matches!(
            execute_package_action(true, "install", &["foo;rm -rf /".into()], true),
            Err(S2Error::Parse { .. })
        ));
        assert!(matches!(
            execute_package_action(true, "remove", &["--force".into()], true),
            Err(S2Error::Parse { .. })
        ));
        assert!(matches!(
            execute_package_action(true, "install", &[], true),
            Err(S2Error::Parse { .. })
        ));

        // Unknown action reports CapabilityUnavailable
        assert!(matches!(
            execute_package_action(true, "purge", &[], true),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
    }

    #[test]
    fn update_check_and_run_dry_run_elevation_and_firmware_boundary() {
        let mgr = UpdateJobManager::new();

        let check_dry = execute_system_update_check(true).unwrap();
        assert_eq!(check_dry.outcome, "planned_dry_run");
        assert_eq!(
            check_dry.native_action.as_deref(),
            Some("pkg version -vRL=")
        );
        assert!(!check_dry.elevation_required);

        let run_all_dry =
            execute_system_update_run(false, &mgr, UpdateScope::All, false, true).unwrap();
        assert_eq!(run_all_dry.outcome, "planned_dry_run");
        assert_eq!(
            run_all_dry.native_action.as_deref(),
            Some("pkg upgrade -y && freebsd-update fetch install --not-running-from-cron")
        );

        let run_sw_dry =
            execute_system_update_run(false, &mgr, UpdateScope::Software, true, true).unwrap();
        assert_eq!(run_sw_dry.outcome, "planned_dry_run");
        assert_eq!(run_sw_dry.native_action.as_deref(), Some("pkg upgrade -y"));

        // Live unprivileged update.run returns elevation_required upfront
        let run_unpriv =
            execute_system_update_run(false, &mgr, UpdateScope::All, false, false).unwrap();
        assert_eq!(run_unpriv.outcome, "elevation_required");
        assert!(!mgr.is_running());

        // Firmware scope honestly reports CapabilityUnavailable on FreeBSD
        assert!(matches!(
            execute_system_update_run(true, &mgr, UpdateScope::Firmware, false, true),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
    }

    #[test]
    fn freebsd_adapter_exposes_packages_and_update_trait_methods_and_descriptors() {
        let adapter =
            FreeBsdAdapter::with_namespace_probe(FreeBsdNamespaceProbe::headless_no_audio());
        let dyn_ref: &dyn SystemAdapter = &adapter;

        let caps = dyn_ref.namespace_capabilities();
        for expected in [
            "system.package.inventory",
            "system.package.updates",
            "system.package.manager.inventory",
            "system.package.refresh",
            "system.package.upgrade",
            "system.package.install",
            "system.package.remove",
            "system.update",
            "system.update.check",
            "system.update.apply",
        ] {
            assert!(
                caps.iter().any(|c| c.namespace == expected),
                "missing expected capability descriptor `{expected}`"
            );
        }

        let managers = dyn_ref.package_managers().unwrap();
        assert_eq!(managers.len(), 1);
        assert_eq!(managers[0].name, "pkg");
        assert_eq!(managers[0].paradigm, PackageParadigm::Imperative);
        assert!(managers[0].supports_query);
        assert!(managers[0].supports_updates_check);
        assert!(managers[0].supports_upgrade);
        assert!(managers[0].supports_install_remove);

        let status = dyn_ref.system_update_status().unwrap();
        assert_eq!(status.tracks, vec!["os".to_owned(), "packages".to_owned()]);
        assert_eq!(status.pending_security_count, 0);
        assert_eq!(status.pending_firmware_count, 0);
        assert!(status.supports_run);

        let check_dry = dyn_ref.system_update_check(true).unwrap();
        assert_eq!(check_dry.outcome, "planned_dry_run");

        let run_dry = dyn_ref
            .system_update_run(UpdateScope::Security, false, true)
            .unwrap();
        assert_eq!(run_dry.outcome, "planned_dry_run");

        let pkg_dry = dyn_ref
            .package_action("install", &["ripgrep".into()], true)
            .unwrap();
        assert_eq!(pkg_dry.outcome, "planned_dry_run");
        assert_eq!(
            pkg_dry.native_action.as_deref(),
            Some("pkg install -y ripgrep")
        );
    }
}
