//! Native Windows Slice 2 software package inventory & whole-machine update orchestration:
//! - `system.package.manager.inventory` (`windows-registry` + `winget` when present)
//! - `system.package.inventory` (fast Win32 Uninstall Registry enumeration across HKLM x64, WOW6432Node x86, and HKCU)
//! - `system.package.updates` (bounded read-only `winget upgrade` table parsing)
//! - `system.package.{refresh,upgrade,install,remove}` (`winget` actions with strict package validation & `--dry-run`)
//! - `system.update` / `system.update.check` / `system.update.apply` (Windows Update Registry policy/history + USO + `winget` async `UpdateJobManager`)
//!
//! All `unsafe` Win32 Registry FFI calls are strictly isolated inside private `mod ffi`;
//! everything outside `mod ffi` is 100% safe Rust with zero new third-party dependencies.

mod adapter;

use crate::win32_util::{read_reg_string, read_reg_u32};
use s2_engine::{PowerActionScheduler, S2Error, UpdateJobHandle, UpdateJobManager};
use s2_spec::{
    NamespaceReceipt, PackageManagerInfo, PackageParadigm, PackageRecord, SystemUpdateStatus,
    UpdateScope, validate_package_name,
};
use std::collections::HashSet;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

pub const PACKAGES_BACKEND: &str = "windows/registry+winget";
pub const UPDATE_BACKEND: &str = "windows/wu+winget";

const HOST_LABEL: &str = "windows";
const USO_CLIENT_EXE: &str = r"C:\Windows\System32\UsoClient.exe";
const SHUTDOWN_EXE: &str = r"C:\Windows\System32\shutdown.exe";

const UNINSTALL_HKLM_X64: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_HKLM_X86: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_HKCU: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

const WU_POLICY_AU_KEY: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU";
const WU_RESULTS_INSTALL_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\Results\Install";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WINGET_UPDATES_TIMEOUT: Duration = Duration::from_secs(8);
const WINGET_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const WINGET_MUTATION_TIMEOUT: Duration = Duration::from_secs(300);
const USO_SCAN_TIMEOUT: Duration = Duration::from_secs(15);
const USO_INSTALL_TIMEOUT: Duration = Duration::from_secs(30);

/// `APPINSTALLER_CLI_ERROR_UPDATE_NOT_APPLICABLE` (`0x8A15002B` / `-1978335189`).
const WINGET_EXIT_UPDATE_NOT_APPLICABLE: i32 = -1_978_335_189;
/// `APPINSTALLER_CLI_ERROR_NO_APPLICATIONS_FOUND` (`0x8A150014` / `-1978335212`).
const WINGET_EXIT_NO_APPLICATIONS_FOUND: i32 = -1_978_335_212;

/// Cached pending `winget` update count populated by `list_package_updates` / `update.check`
/// so `read_system_update_status` stays fast (<5ms) without spawning subprocesses.
static CACHED_PENDING_WINGET_COUNT: AtomicU32 = AtomicU32::new(0);
static CACHED_PENDING_WINGET_KNOWN: AtomicBool = AtomicBool::new(false);

fn elapsed_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis().min(u64::MAX as u128) as u64
}

// ============================================================================
// Pure-Rust Safe Parsers & Planning Helpers
// ============================================================================

/// Converts a display name into a deterministic, shell-safe package slug.
pub(crate) fn slugify_package_id(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+') {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "windows-package".into()
    } else {
        out
    }
}

/// Interprets Windows Update Automatic Update Group Policy registry values
/// (`HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU`).
///
/// When the policy key or values are absent on Windows 10/11, Windows Update defaults
/// to automatic updates enabled (`"Windows Update (Automatic)"`).
pub(crate) fn interpret_wu_au_policy(
    no_auto_update: Option<u32>,
    au_options: Option<u32>,
) -> (Option<bool>, Option<String>) {
    if no_auto_update == Some(1) {
        return (
            Some(false),
            Some("Disabled by policy (NoAutoUpdate=1)".into()),
        );
    }
    match au_options {
        Some(2) => (
            Some(false),
            Some("Notify before download (AUOptions=2)".into()),
        ),
        Some(3) => (
            Some(true),
            Some("Auto download, notify for install (AUOptions=3)".into()),
        ),
        Some(4) => (
            Some(true),
            Some("Windows Update (Scheduled automatic install, AUOptions=4)".into()),
        ),
        Some(5) => (
            Some(true),
            Some("Windows Update (Local admin managed, AUOptions=5)".into()),
        ),
        Some(7) => (
            Some(true),
            Some("Auto download, notify for install/restart (AUOptions=7)".into()),
        ),
        _ => (Some(true), Some("Windows Update (Automatic)".into())),
    }
}

/// Parses a Windows Update `LastSuccessTime` timestamp string (such as `"2026-04-12 08:15:30"`
/// or ISO-8601 `"2026-04-12T08:15:30Z"`, `"2026-04-12T08:15:30.250Z"`, or `Ã‚Â±HH:MM` offset)
/// into Unix epoch milliseconds.
pub(crate) fn parse_wu_timestamp_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.len() < 19 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b' ' | b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year: u32 = trimmed.get(0..4)?.parse().ok()?;
    let month: u32 = trimmed.get(5..7)?.parse().ok()?;
    let day: u32 = trimmed.get(8..10)?.parse().ok()?;
    let hour: u32 = trimmed.get(11..13)?.parse().ok()?;
    let minute: u32 = trimmed.get(14..16)?.parse().ok()?;
    let second_raw: u32 = trimmed.get(17..19)?.parse().ok()?;

    if year < 1970 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second_raw > 60 {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day == 0 || day > max_day {
        return None;
    }
    let second = second_raw.min(59);

    let mut rest = trimmed.get(19..).unwrap_or("");
    let mut millis: u64 = 0;

    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 {
            return None;
        }
        let frac = &after_dot[..frac_len];
        let ms_str = if frac.len() >= 3 {
            frac[..3].to_owned()
        } else {
            format!("{frac:0<3}")
        };
        millis = ms_str.parse().ok()?;
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("z") {
        0
    } else if let Some(sign_char) = rest.as_bytes().first().copied()
        && matches!(sign_char, b'+' | b'-')
    {
        let sign: i64 = if sign_char == b'+' { 1 } else { -1 };
        let tz = &rest[1..];
        let (tz_h, tz_m) = if let Some((h, m)) = tz.split_once(':') {
            if h.len() != 2 || m.len() != 2 {
                return None;
            }
            (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse::<u32>().ok()?, tz[2..4].parse::<u32>().ok()?)
        } else {
            return None;
        };
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        sign * (i64::from(tz_h) * 3600 + i64::from(tz_m) * 60)
    } else {
        return None;
    };

    // Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let utc_secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?
        .checked_sub(offset_secs)?;
    if utc_secs < 0 {
        return None;
    }

    u64::try_from(utc_secs)
        .ok()?
        .checked_mul(1000)?
        .checked_add(millis)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap =
                (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

/// Parses `winget upgrade --accept-source-agreements --disable-interactivity` table output
/// into structured [`PackageRecord`] entries with `update_available: true`.
///
/// Handles carriage-return progress spinners, UTF-8 BOM, truncated `Ã¢â‚¬Â¦` display names,
/// `< version` entries, multi-section explicit-targeting tables, and footer/summary lines.
pub(crate) fn parse_winget_upgrade_table(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut active_cols: Option<Vec<usize>> = None;
    let mut prev_non_empty: Option<String> = None;

    for raw_line in output.lines() {
        let line = normalize_terminal_line(raw_line);
        let trimmed = line.trim();

        if is_winget_separator_line(trimmed) {
            active_cols = prev_non_empty
                .as_deref()
                .and_then(parse_winget_header_columns);
            continue;
        }

        if let Some(ref cols) = active_cols {
            if trimmed.is_empty() {
                active_cols = None;
                continue;
            }
            if let Some(rec) = parse_winget_row(&line, cols) {
                let norm_id = rec.id.to_ascii_lowercase();
                if seen_ids.insert(norm_id) {
                    records.push(rec);
                }
            } else {
                active_cols = None;
            }
        }

        if !trimmed.is_empty() {
            prev_non_empty = Some(line);
        }
    }

    records
}

fn normalize_terminal_line(raw: &str) -> String {
    let after_cr = raw.rsplit('\r').next().unwrap_or(raw);
    after_cr
        .strip_prefix('\u{feff}')
        .unwrap_or(after_cr)
        .to_owned()
}

fn is_winget_separator_line(trimmed: &str) -> bool {
    trimmed.len() >= 10 && trimmed.bytes().all(|b| b == b'-')
}

fn parse_winget_header_columns(header: &str) -> Option<Vec<usize>> {
    let mut starts = Vec::new();
    let mut in_word = false;
    for (idx, ch) in header.chars().enumerate() {
        if ch.is_whitespace() {
            in_word = false;
        } else if !in_word {
            starts.push(idx);
            in_word = true;
        }
    }
    if (4..=5).contains(&starts.len()) {
        Some(starts)
    } else {
        None
    }
}

fn parse_winget_row(line: &str, cols: &[usize]) -> Option<PackageRecord> {
    let (name, id, version, available, source) = extract_winget_columns_aligned(line, cols)
        .or_else(|| extract_winget_columns_spaced(line))?;

    let name = name.trim();
    let id = id.trim();
    let version = version.trim();
    let available = available.trim();
    let source = source.trim();

    if name.is_empty()
        || id.is_empty()
        || version.is_empty()
        || available.is_empty()
        || id.chars().any(char::is_whitespace)
        || available == version
    {
        return None;
    }

    let origin = if source.is_empty() {
        "winget".to_owned()
    } else {
        source.to_owned()
    };

    Some(PackageRecord {
        id: id.to_owned(),
        name: name.to_owned(),
        version: version.to_owned(),
        available_version: Some(available.to_owned()),
        manager: "winget".into(),
        arch: std::env::consts::ARCH.into(),
        summary: format!("Upgrade available: {version} -> {available}"),
        update_available: true,
        security: false,
        origin,
    })
}

fn extract_winget_columns_aligned(
    line: &str,
    cols: &[usize],
) -> Option<(String, String, String, String, String)> {
    if cols.len() < 4 {
        return None;
    }
    let chars: Vec<char> = line.chars().collect();
    // Row must reach at least the start of the `Available` column (index 3).
    if chars.len() <= cols[3] {
        return None;
    }

    // Verify column boundaries sit on whitespace transitions so wide/overflowing rows
    // fall back cleanly to multi-space splitting.
    for &boundary in &cols[1..4] {
        if boundary == 0 || boundary >= chars.len() {
            return None;
        }
        if !chars[boundary - 1].is_whitespace() && !chars[boundary].is_whitespace() {
            return None;
        }
    }
    if let Some(&c4) = cols.get(4)
        && c4 < chars.len()
        && c4 > 0
        && !chars[c4 - 1].is_whitespace()
        && !chars[c4].is_whitespace()
    {
        return None;
    }

    let slice = |start: usize, end: usize| -> String {
        let s = start.min(chars.len());
        let e = end.min(chars.len());
        if s >= e {
            String::new()
        } else {
            chars[s..e].iter().collect()
        }
    };

    let name = slice(cols[0], cols[1]);
    let id = slice(cols[1], cols[2]);
    let version = slice(cols[2], cols[3]);
    let (available, source) = if let Some(&c4) = cols.get(4) {
        (slice(cols[3], c4), slice(c4, chars.len()))
    } else {
        (slice(cols[3], chars.len()), String::new())
    };

    Some((name, id, version, available, source))
}

fn extract_winget_columns_spaced(line: &str) -> Option<(String, String, String, String, String)> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut space_run = 0usize;

    for ch in line.chars() {
        if ch == ' ' || ch == '\t' {
            space_run += 1;
            if space_run == 1 && !cur.is_empty() {
                cur.push(' ');
            } else if space_run == 2 && !cur.is_empty() {
                let trimmed = cur.trim().to_owned();
                if !trimmed.is_empty() {
                    parts.push(trimmed);
                }
                cur.clear();
            }
        } else {
            space_run = 0;
            cur.push(ch);
        }
    }
    let tail = cur.trim().to_owned();
    if !tail.is_empty() {
        parts.push(tail);
    }

    match parts.len() {
        0..=3 => None,
        4 => Some((
            parts[0].clone(),
            parts[1].clone(),
            parts[2].clone(),
            parts[3].clone(),
            String::new(),
        )),
        5 => Some((
            parts[0].clone(),
            parts[1].clone(),
            parts[2].clone(),
            parts[3].clone(),
            parts[4].clone(),
        )),
        n => {
            // Preserve multi-part names separated by accidental double spaces by taking
            // the trailing 4 columns as `(id, version, available, source)`.
            let name = parts[..n - 4].join(" ");
            Some((
                name,
                parts[n - 4].clone(),
                parts[n - 3].clone(),
                parts[n - 2].clone(),
                parts[n - 1].clone(),
            ))
        }
    }
}

/// Structured command plan for a `winget` package action (`refresh`, `upgrade`, `install`, `remove`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PackageActionPlan {
    pub action: String,
    pub package: Option<String>,
    pub winget_args: Vec<String>,
    pub native_action: String,
    pub elevation_required: bool,
    pub inspect_cmd: String,
    pub dry_run_message: String,
}

/// Validates action & arguments and constructs a deterministic `winget` execution plan.
pub(crate) fn build_package_action_plan(
    action: &str,
    args: &[String],
) -> Result<PackageActionPlan, S2Error> {
    let normalized = action.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "refresh" => {
            let winget_args = vec!["source".into(), "update".into()];
            let native_action = "winget source update".to_owned();
            Ok(PackageActionPlan {
                action: normalized,
                package: None,
                winget_args,
                native_action: native_action.clone(),
                elevation_required: false,
                inspect_cmd: "s2 get packages.updates".into(),
                dry_run_message: format!(
                    "Dry-run plan: would refresh winget package source metadata via `{native_action}`."
                ),
            })
        }
        "upgrade" => {
            let winget_args = vec![
                "upgrade".into(),
                "--all".into(),
                "--silent".into(),
                "--accept-package-agreements".into(),
                "--accept-source-agreements".into(),
            ];
            let native_action =
                "winget upgrade --all --silent --accept-package-agreements --accept-source-agreements"
                    .to_owned();
            Ok(PackageActionPlan {
                action: normalized,
                package: None,
                winget_args,
                native_action: native_action.clone(),
                elevation_required: true,
                inspect_cmd: "s2 get packages.updates".into(),
                dry_run_message: format!(
                    "Dry-run plan: would upgrade all pending winget packages via `{native_action}`."
                ),
            })
        }
        "install" => {
            let raw_name = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing package name/id for `system.package.install`".into(),
                hint: "Example: `s2 run package.install Microsoft.PowerToys --dry-run`".into(),
            })?;
            let pkg = validate_package_name(raw_name).map_err(|msg| S2Error::Query {
                domain: "system.package.install".into(),
                message: msg,
                hint:
                    "Provide a valid winget package ID (e.g. `Microsoft.PowerToys` or `Git.Git`)."
                        .into(),
            })?;
            let winget_args = vec![
                "install".into(),
                "--exact".into(),
                "--id".into(),
                pkg.clone(),
                "--silent".into(),
                "--accept-package-agreements".into(),
                "--accept-source-agreements".into(),
            ];
            let native_action = format!(
                "winget install --exact --id {pkg} --silent --accept-package-agreements --accept-source-agreements"
            );
            Ok(PackageActionPlan {
                action: normalized,
                package: Some(pkg.clone()),
                winget_args,
                native_action: native_action.clone(),
                elevation_required: true,
                inspect_cmd: "s2 get packages".into(),
                dry_run_message: format!(
                    "Dry-run plan: would install package `{pkg}` via `{native_action}`."
                ),
            })
        }
        "remove" => {
            let raw_name = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing package name/id for `system.package.remove`".into(),
                hint: "Example: `s2 run package.remove Microsoft.PowerToys --dry-run`".into(),
            })?;
            let pkg = validate_package_name(raw_name).map_err(|msg| S2Error::Query {
                domain: "system.package.remove".into(),
                message: msg,
                hint:
                    "Provide a valid winget package ID (e.g. `Microsoft.PowerToys` or `Git.Git`)."
                        .into(),
            })?;
            let winget_args = vec![
                "uninstall".into(),
                "--exact".into(),
                "--id".into(),
                pkg.clone(),
                "--silent".into(),
            ];
            let native_action = format!("winget uninstall --exact --id {pkg} --silent");
            Ok(PackageActionPlan {
                action: normalized,
                package: Some(pkg.clone()),
                winget_args,
                native_action: native_action.clone(),
                elevation_required: true,
                inspect_cmd: "s2 get packages".into(),
                dry_run_message: format!(
                    "Dry-run plan: would remove package `{pkg}` via `{native_action}`."
                ),
            })
        }
        other => Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.package.{other}"),
            host: HOST_LABEL.into(),
            reason: format!("unsupported package action `{other}` on Windows"),
            siblings: vec![
                "system.package.refresh".into(),
                "system.package.upgrade".into(),
                "system.package.install".into(),
                "system.package.remove".into(),
            ],
        }),
    }
}

/// Converts a [`PackageActionPlan`] into a clean `planned_dry_run` receipt.
pub(crate) fn dry_run_package_receipt(plan: &PackageActionPlan) -> NamespaceReceipt {
    NamespaceReceipt {
        namespace: format!("system.package.{}", plan.action),
        verb: "run".into(),
        dry_run: true,
        outcome: "planned_dry_run".into(),
        backend: PACKAGES_BACKEND.into(),
        elevation_required: plan.elevation_required,
        elapsed_ms: 0,
        previous: None,
        current: Some(serde_json::json!({
            "action": plan.action,
            "package": plan.package,
            "manager": "winget",
        })),
        message: plan.dry_run_message.clone(),
        native_action: Some(plan.native_action.clone()),
        inspect_cmd: Some(plan.inspect_cmd.clone()),
    }
}

/// Builds the native command summary for `system.update.apply`.
pub(crate) fn build_update_run_native_action(scope: UpdateScope, has_winget: bool) -> String {
    let mut parts = vec![
        format!("{USO_CLIENT_EXE} StartInteractiveScan"),
        format!("{USO_CLIENT_EXE} StartDownload"),
        format!("{USO_CLIENT_EXE} StartInstall"),
    ];
    if has_winget && matches!(scope, UpdateScope::All | UpdateScope::Software) {
        parts.push(
            "winget upgrade --all --silent --accept-package-agreements --accept-source-agreements"
                .into(),
        );
    }
    parts.join(" && ")
}

// ============================================================================
// Package Manager Discovery & Inventory (`system.package.*`)
// ============================================================================

/// Probes `PATH` and `%LOCALAPPDATA%\Microsoft\WindowsApps\winget.exe` for `winget.exe`.
///
/// Uses `symlink_metadata` in addition to `is_file` so Windows App Execution Alias reparse
/// points under `WindowsApps` are detected reliably without spawning a subprocess.
pub fn find_winget_exe() -> Option<PathBuf> {
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join("winget.exe");
            if is_executable_candidate(&candidate) {
                return Some(candidate);
            }
        }
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let candidate = PathBuf::from(local_app_data)
            .join("Microsoft")
            .join("WindowsApps")
            .join("winget.exe");
        if is_executable_candidate(&candidate) {
            return Some(candidate);
        }
    }
    let root = PathBuf::from(
        std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()),
    )
    .join("WindowsApps");
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let version = name
                .strip_prefix("Microsoft.DesktopAppInstaller_")?
                .strip_suffix("_x64__8wekyb3d8bbwe")?;
            let key: [u32; 4] = version
                .split('.')
                .map(str::parse)
                .collect::<Result<Vec<_>, _>>()
                .ok()?
                .try_into()
                .ok()?;
            let exe = e.path().join("winget.exe");
            exe.is_file().then_some((key, exe))
        })
        .max()
        .map(|(_, p)| p)
}

fn is_executable_candidate(path: &Path) -> bool {
    path.is_file() || std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir())
}

/// Detects available Windows package managers (`windows-registry` always; `winget` when present).
pub fn detect_package_managers() -> Vec<PackageManagerInfo> {
    let mut managers = vec![PackageManagerInfo {
        name: "windows-registry".into(),
        paradigm: PackageParadigm::Imperative,
        supports_query: true,
        supports_updates_check: false,
        supports_upgrade: false,
        supports_install_remove: false,
        detail: Some("Win32 Uninstall Registry (HKLM x64/WOW6432Node + HKCU)".into()),
    }];

    if let Some(winget_path) = find_winget_exe() {
        managers.push(PackageManagerInfo {
            name: "winget".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some(winget_path.to_string_lossy().into_owned()),
        });
    }

    managers
}

/// Enumerates installed software packages directly from the native Win32 Uninstall Registry
/// across HKLM x64, HKLM WOW6432Node x86, and HKCU user hives (<20ms, zero subprocesses).
pub fn list_installed_packages() -> Vec<PackageRecord> {
    let hives = [
        (HKEY_LOCAL_MACHINE, UNINSTALL_HKLM_X64, "x64", "hklm-x64"),
        (HKEY_LOCAL_MACHINE, UNINSTALL_HKLM_X86, "x86", "hklm-x86"),
        (HKEY_CURRENT_USER, UNINSTALL_HKCU, "user", "hkcu"),
    ];

    let mut seen_name_ver: HashSet<(String, String)> = HashSet::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut records = Vec::new();

    for (root, subkey, arch, hive_origin) in hives {
        for raw in ffi::enumerate_uninstall_hive(root, subkey) {
            if raw.system_component == Some(1) {
                continue;
            }
            let name = raw.display_name.trim().to_owned();
            if name.is_empty() {
                continue;
            }
            let version = raw.display_version.trim().to_owned();
            let publisher = raw.publisher.trim().to_owned();

            let dedup_key = (name.to_ascii_lowercase(), version.to_ascii_lowercase());
            if !seen_name_ver.insert(dedup_key) {
                continue;
            }

            let base_id = slugify_package_id(&name);
            let mut id = if used_ids.insert(base_id.clone()) {
                base_id.clone()
            } else if !version.is_empty() {
                let with_ver = format!("{base_id}@{version}");
                if used_ids.insert(with_ver.clone()) {
                    with_ver
                } else {
                    format!("{base_id}-{arch}@{version}")
                }
            } else {
                let with_arch = format!("{base_id}-{arch}");
                used_ids.insert(with_arch.clone());
                with_arch
            };
            // Guarantee uniqueness if an edge case collides on id.
            let mut suffix = 2u32;
            while records.iter().any(|r: &PackageRecord| r.id == id) {
                id = format!("{base_id}-{suffix}");
                suffix += 1;
            }

            let origin = if !publisher.is_empty() {
                publisher.clone()
            } else {
                hive_origin.to_owned()
            };
            let summary = if !publisher.is_empty() {
                format!("{publisher} ({arch})")
            } else {
                format!("Windows application ({arch})")
            };

            records.push(PackageRecord {
                id,
                name,
                version,
                available_version: None,
                manager: "windows-registry".into(),
                arch: arch.to_owned(),
                summary,
                update_available: false,
                security: false,
                origin,
            });
        }
    }

    records.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.version.cmp(&b.version))
            .then_with(|| a.arch.cmp(&b.arch))
    });
    records
}

/// Checks for pending software updates via bounded `winget upgrade` (8s timeout, `CREATE_NO_WINDOW`).
///
/// Missing or failed WinGet checks cannot prove the machine is up to date.
pub fn list_package_updates() -> Result<Vec<PackageRecord>, S2Error> {
    CACHED_PENDING_WINGET_KNOWN.store(false, Ordering::Release);
    let winget = find_winget_exe().ok_or_else(|| {
        S2Error::Adapter("WinGet unavailable. Check App Installer in this user's session.".into())
    })?;
    let output = run_bounded_output(
        &winget,
        &[
            "upgrade",
            "--accept-source-agreements",
            "--disable-interactivity",
        ],
        WINGET_UPDATES_TIMEOUT,
    );
    let res = output.ok_or_else(|| S2Error::Adapter("Cannot start winget upgrade.".into()))?;
    if res.timed_out
        || !(res.success
            || matches!(
                res.exit_code,
                Some(WINGET_EXIT_UPDATE_NOT_APPLICABLE | WINGET_EXIT_NO_APPLICATIONS_FOUND)
            ))
    {
        return Err(S2Error::Adapter(
            "WinGet check failed or timed out. Check sources with winget upgrade.".into(),
        ));
    }
    let updates = parse_winget_upgrade_table(&res.stdout);
    CACHED_PENDING_WINGET_COUNT.store(
        u32::try_from(updates.len()).unwrap_or(u32::MAX),
        Ordering::Release,
    );
    CACHED_PENDING_WINGET_KNOWN.store(true, Ordering::Release);
    Ok(updates)
}

// WinGet accepts one exact ID per invocation. Validate the entire selection
// before the first mutation and use precisely the same commands for preview.
fn install_batch(
    args: &[String],
    dry_run: bool,
    mut run: impl FnMut(PackageActionPlan) -> Result<NamespaceReceipt, S2Error>,
) -> Result<NamespaceReceipt, S2Error> {
    let plans = args
        .iter()
        .map(|arg| build_package_action_plan("install", std::slice::from_ref(arg)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut receipt = dry_run_package_receipt(&plans[0]);
    receipt.native_action = Some(
        plans
            .iter()
            .map(|p| p.native_action.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    receipt.current =
        Some(serde_json::json!({"action":"install", "manager":"winget", "packages":args}));
    receipt.message = format!("Planned {} sequential WinGet installs.", plans.len());
    if !dry_run {
        let started = Instant::now();
        let mut changed = false;
        for (index, plan) in plans.into_iter().enumerate() {
            let result = run(plan).map_err(|e| S2Error::Adapter(format!(
                "WinGet stopped at {} after {index} completed commands. Earlier changes may remain. {e}", args[index]
            )))?;
            changed |= result.outcome == "applied";
        }
        receipt.elapsed_ms = elapsed_ms(started);
        receipt.dry_run = false;
        receipt.outcome = if changed { "applied" } else { "no_op" }.into();
        receipt.message = format!("Completed {} WinGet commands.", args.len());
    }
    Ok(receipt)
}

/// Executes or dry-run plans a `winget` package action (`refresh`, `upgrade`, `install`, `remove`).
pub fn execute_package_action(
    _elevated: bool,
    action: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if action.trim().eq_ignore_ascii_case("install") && args.len() > 1 {
        return install_batch(args, dry_run, |plan| execute_plan(plan, false));
    }
    execute_plan(build_package_action_plan(action, args)?, dry_run)
}

fn execute_plan(plan: PackageActionPlan, dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let Some(winget) = find_winget_exe() else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.package.{}", plan.action),
            host: HOST_LABEL.into(),
            reason: "winget.exe (Windows Package Manager) is not available on this host".into(),
            siblings: vec![
                "system.package.inventory".into(),
                "system.package.manager.inventory".into(),
            ],
        });
    };

    if dry_run {
        return Ok(dry_run_package_receipt(&plan));
    }

    let timeout = if plan.action == "refresh" {
        WINGET_REFRESH_TIMEOUT
    } else {
        WINGET_MUTATION_TIMEOUT
    };
    let arg_refs: Vec<&str> = plan.winget_args.iter().map(String::as_str).collect();
    let res = run_bounded_output(&winget, &arg_refs, timeout).ok_or_else(|| {
        S2Error::Adapter(format!(
            "failed to spawn `{}` for `system.package.{}`",
            winget.display(),
            plan.action
        ))
    })?;

    if res.timed_out {
        return Err(S2Error::Adapter(format!(
            "`{}` timed out after {}s",
            plan.native_action,
            timeout.as_secs()
        )));
    }

    let exit_code = res.exit_code.unwrap_or(-1);
    let is_no_op = exit_code == WINGET_EXIT_UPDATE_NOT_APPLICABLE
        || (plan.action == "upgrade" && exit_code == WINGET_EXIT_NO_APPLICATIONS_FOUND);

    if !res.success && !is_no_op {
        let detail = summarize_command_output(&res.stdout, &res.stderr);
        return Err(S2Error::Adapter(format!(
            "`{}` failed (exit code {exit_code}): {detail}",
            plan.native_action
        )));
    }

    if plan.action == "upgrade" {
        CACHED_PENDING_WINGET_KNOWN.store(false, Ordering::Release);
    }

    let outcome = if is_no_op { "no_op" } else { "applied" };
    let message = if is_no_op {
        format!("No applicable package changes for `{}`.", plan.action)
    } else if let Some(ref pkg) = plan.package {
        format!("Completed winget `{}` for `{pkg}`.", plan.action)
    } else {
        format!("Completed winget `{}`.", plan.action)
    };

    Ok(NamespaceReceipt {
        namespace: format!("system.package.{}", plan.action),
        verb: "run".into(),
        dry_run: false,
        outcome: outcome.into(),
        backend: PACKAGES_BACKEND.into(),
        elevation_required: plan.elevation_required,
        elapsed_ms: elapsed_ms(t0),
        previous: None,
        current: Some(serde_json::json!({
            "action": plan.action,
            "package": plan.package,
            "manager": "winget",
            "exit_code": exit_code,
            "output_tail": last_non_empty_lines(&res.stdout, 5),
        })),
        message,
        native_action: Some(plan.native_action),
        inspect_cmd: Some(plan.inspect_cmd),
    })
}

// ============================================================================
// Whole-Machine Update Status & Orchestration (`system.update.*`)
// ============================================================================

/// Reads live Windows Update Registry policy/install history, reboot-required state,
/// available update tracks, and merges any active/recent [`UpdateJobManager`] snapshot.
pub fn read_system_update_status(
    power_scheduler: &PowerActionScheduler,
    job_mgr: &UpdateJobManager,
) -> SystemUpdateStatus {
    let no_auto_update = read_reg_u32(HKEY_LOCAL_MACHINE, WU_POLICY_AU_KEY, "NoAutoUpdate");
    let au_options = read_reg_u32(HKEY_LOCAL_MACHINE, WU_POLICY_AU_KEY, "AUOptions");
    let (auto_update_enabled, auto_update_schedule) =
        interpret_wu_au_policy(no_auto_update, au_options);

    let reg_last_run_at_ms = read_reg_string(
        HKEY_LOCAL_MACHINE,
        WU_RESULTS_INSTALL_KEY,
        "LastSuccessTime",
    )
    .and_then(|s| parse_wu_timestamp_ms(&s));

    let has_winget = find_winget_exe().is_some();
    let mut tracks = vec!["windows-update".into(), "drivers".into(), "firmware".into()];
    if has_winget {
        tracks.push("winget".into());
    }

    let power = crate::power::read_power_status(power_scheduler);
    let active_job = job_mgr.snapshot();

    let pending_software_count = if CACHED_PENDING_WINGET_KNOWN.load(Ordering::Acquire) {
        Some(CACHED_PENDING_WINGET_COUNT.load(Ordering::Acquire))
    } else {
        None
    };

    let reboot_required =
        power.reboot_required || active_job.as_ref().is_some_and(|j| j.reboot_required);

    let (state, last_run_at_ms, last_outcome) = if let Some(ref job) = active_job {
        let merged_last_run = match (job.finished_at_ms, reg_last_run_at_ms) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, b) => b,
        };
        if job.finished_at_ms.is_none() {
            (job.state.clone(), merged_last_run, "running".into())
        } else if job.state == "failed" {
            ("failed".into(), merged_last_run, "failed".into())
        } else if reboot_required {
            ("reboot_required".into(), merged_last_run, "ok".into())
        } else if pending_software_count.is_some_and(|count| count > 0) {
            ("updates_available".into(), merged_last_run, "ok".into())
        } else {
            ("up_to_date".into(), merged_last_run, "ok".into())
        }
    } else {
        let state = if reboot_required {
            "reboot_required".into()
        } else if pending_software_count.is_some_and(|count| count > 0) {
            "updates_available".into()
        } else {
            "idle".into()
        };
        let outcome = if reg_last_run_at_ms.is_some() {
            "ok".into()
        } else {
            "unknown".into()
        };
        (state, reg_last_run_at_ms, outcome)
    };

    let detail = if !power.reboot_reasons.is_empty() {
        Some(power.reboot_reasons.join("; "))
    } else if !has_winget {
        Some("Software count unknown. Check App Installer in your user session.".into())
    } else if pending_software_count.is_none() {
        Some(
            "Windows Update (OS/drivers/firmware) + winget detected; run `system.update.check` to refresh pending winget count."
                .into(),
        )
    } else {
        Some("Windows Update manages OS, driver, and UEFI/capsule firmware updates.".into())
    };

    SystemUpdateStatus {
        auto_update_enabled,
        auto_update_schedule,
        state,
        last_run_at_ms,
        last_outcome,
        tracks,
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

/// Checks for pending software updates (`winget`) and triggers a read-only Windows Update scan
/// (`UsoClient StartScan`) when elevated, or returns a clean dry-run plan.
pub fn execute_system_update_check(
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let has_winget = find_winget_exe().is_some();
    let native_action = if has_winget {
        format!(
            "{USO_CLIENT_EXE} StartScan && winget upgrade --accept-source-agreements --disable-interactivity"
        )
    } else {
        format!("{USO_CLIENT_EXE} StartScan")
    };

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
            current: Some(serde_json::json!({
                "winget_available": has_winget,
                "uso_scan_requires_elevation": true,
            })),
            message: if has_winget {
                format!(
                    "Dry-run plan: would check pending winget updates and trigger read-only Windows Update scan (`{native_action}`; USO scan requires Administrator elevation)."
                )
            } else {
                format!(
                    "Dry-run plan: would trigger read-only Windows Update scan (`{native_action}`; requires Administrator elevation)."
                )
            },
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get update".into()),
        });
    }

    let winget_updates = if has_winget {
        list_package_updates()?
    } else {
        Vec::new()
    };
    let pending_winget_count = winget_updates.len();

    let uso_scan_triggered = if elevated && Path::new(USO_CLIENT_EXE).exists() {
        run_bounded_output(Path::new(USO_CLIENT_EXE), &["StartScan"], USO_SCAN_TIMEOUT)
            .is_some_and(|r| !r.timed_out && r.success)
    } else {
        false
    };

    let message = match (uso_scan_triggered, has_winget) {
        (true, true) => format!(
            "Triggered Windows Update scan (UsoClient StartScan) and found {pending_winget_count} pending winget update(s)."
        ),
        (true, false) => {
            "Triggered Windows Update scan (UsoClient StartScan); winget is not installed.".into()
        }
        (false, true) if !elevated => format!(
            "Found {pending_winget_count} pending winget update(s) (Windows Update scan via UsoClient StartScan skipped: requires Administrator elevation)."
        ),
        (false, true) => format!(
            "Found {pending_winget_count} pending winget update(s) (UsoClient StartScan unavailable or did not complete)."
        ),
        (false, false) if !elevated => {
            "Skipped Windows Update scan (UsoClient StartScan requires Administrator elevation) and winget is not installed.".into()
        }
        (false, false) => {
            "Windows Update scan via UsoClient StartScan could not be triggered and winget is not installed.".into()
        }
    };

    Ok(NamespaceReceipt {
        namespace: "system.update.check".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: if uso_scan_triggered {
            "started"
        } else {
            "incomplete"
        }
        .into(),
        backend: UPDATE_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: None,
        current: Some(serde_json::json!({
            "pending_winget_count": has_winget.then_some(pending_winget_count),
            "uso_scan_triggered": uso_scan_triggered,
            "winget_available": has_winget,
            "elevated": elevated,
        })),
        message,
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get update".into()),
    })
}

/// Triggers or dry-run plans a single-flight asynchronous whole-machine Windows update job
/// (`UsoClient` scan/download/install + `winget upgrade --all` for `all`/`software` scopes).
pub fn execute_system_update_run(
    elevated: bool,
    job_mgr: &UpdateJobManager,
    scope: UpdateScope,
    auto_reboot: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let winget_exe = find_winget_exe();
    let has_winget = winget_exe.is_some();
    let run_winget = has_winget && matches!(scope, UpdateScope::All | UpdateScope::Software);
    let native_action = build_update_run_native_action(scope, has_winget);

    if dry_run {
        let reboot_note = if auto_reboot {
            "will reboot automatically if required"
        } else {
            "will not auto-reboot (sets reboot_required if needed)"
        };
        return Ok(NamespaceReceipt {
            namespace: "system.update.apply".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: UPDATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: job_mgr.snapshot().map(|j| serde_json::json!(j)),
            current: Some(serde_json::json!({
                "scope": scope.as_str(),
                "auto_reboot": auto_reboot,
                "windows_update": true,
                "winget": run_winget,
            })),
            message: format!(
                "Dry-run plan: would start async whole-machine Windows update job (scope={}, {reboot_note}) via `{native_action}` (requires Administrator elevation).",
                scope.as_str()
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get update".into()),
        });
    }

    if !elevated {
        return Err(S2Error::Adapter(
            "elevation required: Windows whole-machine update (`system.update.apply`) requires an Administrator token; re-run from an elevated terminal or service".into(),
        ));
    }

    let initial_phase = format!(
        "Starting Windows Update orchestration (scope={})",
        scope.as_str()
    );
    let start_result = job_mgr.start_job(scope, initial_phase, move |handle| {
        run_windows_update_worker(handle, scope, auto_reboot, winget_exe);
    });

    match start_result {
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
            elapsed_ms: elapsed_ms(t0),
            previous: None,
            current: Some(serde_json::json!(snap)),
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
            inspect_cmd: Some("s2 get update".into()),
        }),
        Err(active) => Ok(NamespaceReceipt {
            namespace: "system.update.apply".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "already_running".into(),
            backend: UPDATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: elapsed_ms(t0),
            previous: Some(serde_json::json!(active)),
            current: Some(serde_json::json!(active)),
            message: format!(
                "Update job `{}` is already running ({}); monitor progress via `s2 watch update`.",
                active.job_id, active.phase
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get update".into()),
        }),
    }
}

fn run_windows_update_worker(
    handle: UpdateJobHandle,
    scope: UpdateScope,
    auto_reboot: bool,
    winget_exe: Option<PathBuf>,
) {
    let uso_path = Path::new(USO_CLIENT_EXE);
    let mut any_step_succeeded = false;
    let mut errors: Vec<String> = Vec::new();

    // 1. Windows Update via USO (covers OS, security patches, drivers, and firmware capsules).
    if uso_path.exists() {
        let uso_steps: [(&str, &str, &str, u8, Duration); 3] = [
            (
                "checking",
                "Scanning for Windows Updates (UsoClient StartInteractiveScan)",
                "StartInteractiveScan",
                15,
                USO_SCAN_TIMEOUT,
            ),
            (
                "downloading",
                "Downloading Windows Updates (UsoClient StartDownload)",
                "StartDownload",
                40,
                USO_INSTALL_TIMEOUT,
            ),
            (
                "applying",
                "Installing Windows Updates (UsoClient StartInstall)",
                "StartInstall",
                65,
                USO_INSTALL_TIMEOUT,
            ),
        ];

        for (state, phase, arg, pct, timeout) in uso_steps {
            handle.set_phase(state, phase, Some(pct));
            handle.push_log(format!("Running {USO_CLIENT_EXE} {arg}"));
            match run_bounded_output(uso_path, &[arg], timeout) {
                Some(res) if !res.timed_out && res.success => {
                    any_step_succeeded = true;
                    handle.push_log(format!("UsoClient {arg} dispatched cleanly"));
                }
                Some(res) if res.timed_out => {
                    handle.push_log(format!(
                        "UsoClient {arg} timed out after {}s (continuing)",
                        timeout.as_secs()
                    ));
                }
                Some(res) => {
                    let code = res.exit_code.unwrap_or(-1);
                    handle.push_log(format!("UsoClient {arg} exited with code {code}"));
                }
                None => {
                    errors.push(format!("failed to invoke {USO_CLIENT_EXE} {arg}"));
                    handle.push_log(format!("Failed to invoke {USO_CLIENT_EXE} {arg}"));
                }
            }
        }
    } else {
        handle.push_log(format!("{USO_CLIENT_EXE} not found on host"));
    }

    // 2. Winget software package upgrades when scope is `all` or `software`.
    if matches!(scope, UpdateScope::All | UpdateScope::Software)
        && let Some(ref winget) = winget_exe
    {
        handle.set_phase("applying", "Upgrading winget software packages", Some(80));
        handle.push_log(
            "Running winget upgrade --all --silent --accept-package-agreements --accept-source-agreements",
        );
        match run_bounded_output(
            winget,
            &[
                "upgrade",
                "--all",
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
            ],
            WINGET_MUTATION_TIMEOUT,
        ) {
            Some(res) if !res.timed_out => {
                for line in last_non_empty_lines(&res.stdout, 10) {
                    handle.push_log(line);
                }
                let code = res.exit_code.unwrap_or(-1);
                if res.success
                    || code == WINGET_EXIT_UPDATE_NOT_APPLICABLE
                    || code == WINGET_EXIT_NO_APPLICATIONS_FOUND
                {
                    any_step_succeeded = true;
                    CACHED_PENDING_WINGET_KNOWN.store(false, Ordering::Release);
                    handle.push_log("winget upgrade completed");
                } else {
                    let msg = format!(
                        "winget upgrade exited with code {code}: {}",
                        summarize_command_output(&res.stdout, &res.stderr)
                    );
                    handle.push_log(&msg);
                    errors.push(msg);
                }
            }
            Some(_) => {
                let msg = format!(
                    "winget upgrade timed out after {}s",
                    WINGET_MUTATION_TIMEOUT.as_secs()
                );
                handle.push_log(&msg);
                errors.push(msg);
            }
            None => {
                let msg = format!("failed to launch {}", winget.display());
                handle.push_log(&msg);
                errors.push(msg);
            }
        }
    }

    if !any_step_succeeded && !errors.is_empty() {
        handle.finish_err(errors.join("; "));
        return;
    }

    let power = crate::power::read_power_status(&PowerActionScheduler::new());
    let reboot_required = power.reboot_required;
    if reboot_required && auto_reboot {
        handle.push_log("Reboot required and reboot=if_needed set; scheduling reboot in 5s.");
        if !run_bounded_output(
            Path::new(SHUTDOWN_EXE),
            &["/r", "/t", "5", "/d", "p:0:0"],
            Duration::from_secs(5),
        )
        .is_some_and(|out| out.success && !out.timed_out)
        {
            handle.finish_err("Update completed but reboot request failed");
            return;
        }
    }

    let final_phase = if reboot_required {
        "Updates applied; Windows reboot required to complete installation"
    } else {
        "Windows update orchestration completed"
    };
    handle.finish_ok(final_phase, reboot_required);
}

// ============================================================================
// Safe Bounded Subprocess Helpers (`CREATE_NO_WINDOW`)
// ============================================================================

struct BoundedOutput {
    success: bool,
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: String,
    stderr: String,
}

pub(crate) fn power_output(name: &str, args: &[&str]) -> Option<String> {
    let root = std::env::var_os("SystemRoot")?;
    let program = Path::new(&root).join("System32").join(name);
    let out = run_bounded_output(&program, args, Duration::from_millis(1800))?;
    (out.success && !out.timed_out && out.stdout.len() <= 262144).then_some(out.stdout)
}

pub(crate) fn smart_json(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Option<serde_json::Value> {
    let out = run_bounded_output(program, args, timeout)?;
    if out.timed_out || out.stdout.len() > 262144 {
        return None;
    }
    serde_json::from_str(&out.stdout).ok()
}

fn run_bounded_output(program: &Path, args: &[&str], timeout: Duration) -> Option<BoundedOutput> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().ok()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + timeout;
    let (success, exit_code, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (status.success(), status.code(), false),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break (false, None, true);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break (false, None, false);
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    Some(BoundedOutput {
        success,
        exit_code,
        timed_out,
        stdout,
        stderr,
    })
}

fn last_non_empty_lines(text: &str, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = text
        .lines()
        .map(normalize_terminal_line)
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() > max_lines {
        let drop_count = lines.len() - max_lines;
        lines.drain(0..drop_count);
    }
    lines
}

fn summarize_command_output(stdout: &str, stderr: &str) -> String {
    let err_tail = last_non_empty_lines(stderr, 3);
    if !err_tail.is_empty() {
        return err_tail.join(" | ");
    }
    let out_tail = last_non_empty_lines(stdout, 3);
    if !out_tail.is_empty() {
        return out_tail.join(" | ");
    }
    "no output".into()
}

// ============================================================================
// Isolated Win32 Registry FFI (`unsafe` confined strictly to this module)
// ============================================================================

struct RawUninstallEntry {
    display_name: String,
    display_version: String,
    publisher: String,
    system_component: Option<u32>,
}

mod ffi {
    use super::RawUninstallEntry;
    use crate::win32_util::{OwnedRegKey, from_wide_slice, to_wide};
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS};
    use windows::Win32::System::Registry::{
        HKEY, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegEnumKeyExW,
        RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    pub(super) fn enumerate_uninstall_hive(root: HKEY, subkey: &str) -> Vec<RawUninstallEntry> {
        let subkey_w = to_wide(subkey);
        let mut hroot = HKEY::default();
        // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hroot` receives the opened handle.
        let status = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hroot,
            )
        };
        if status.is_err() {
            return Vec::new();
        }
        let _root_guard = OwnedRegKey(hroot);

        let mut entries = Vec::new();
        let mut name_buf: Vec<u16> = vec![0u16; 260];
        let mut index: u32 = 0;

        loop {
            let mut name_len: u32 = name_buf.len() as u32;
            // SAFETY: `hroot` is open for `KEY_READ`; `name_buf` has capacity `name_len` UTF-16 units.
            let enum_status = unsafe {
                RegEnumKeyExW(
                    hroot,
                    index,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };

            if enum_status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if enum_status == ERROR_MORE_DATA {
                let new_cap = (name_buf.len() * 2).min(4096);
                if new_cap == name_buf.len() {
                    index += 1;
                    continue;
                }
                name_buf.resize(new_cap, 0);
                continue;
            }
            index += 1;
            if enum_status.is_err() || name_len == 0 {
                continue;
            }

            let actual_len = (name_len as usize).min(name_buf.len().saturating_sub(1));
            name_buf[actual_len] = 0;

            let mut hchild = HKEY::default();
            // SAFETY: `name_buf` is NUL-terminated at `actual_len`; `hchild` receives the opened subkey.
            let open_status = unsafe {
                RegOpenKeyExW(
                    hroot,
                    PCWSTR(name_buf.as_ptr()),
                    Some(0),
                    KEY_READ,
                    &mut hchild,
                )
            };
            if open_status.is_err() {
                continue;
            }
            let _child_guard = OwnedRegKey(hchild);

            let system_component = query_open_reg_u32(hchild, "SystemComponent");
            if system_component == Some(1) {
                continue;
            }

            let Some(display_name) = query_open_reg_string(hchild, "DisplayName") else {
                continue;
            };
            if display_name.trim().is_empty() {
                continue;
            }
            let display_version =
                query_open_reg_string(hchild, "DisplayVersion").unwrap_or_default();
            let publisher = query_open_reg_string(hchild, "Publisher").unwrap_or_default();

            entries.push(RawUninstallEntry {
                display_name,
                display_version,
                publisher,
                system_component,
            });
        }

        entries
    }

    fn query_open_reg_u32(hkey: HKEY, value_name: &str) -> Option<u32> {
        let value_w = to_wide(value_name);
        let mut value_type = REG_VALUE_TYPE::default();
        let mut data: u32 = 0;
        let mut byte_len: u32 = std::mem::size_of::<u32>() as u32;
        // SAFETY: `hkey` is open for `KEY_READ`, `value_w` is NUL-terminated, `data` is 4 bytes.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut value_type),
                Some((&mut data as *mut u32).cast::<u8>()),
                Some(&mut byte_len),
            )
        };
        if status.is_err() || value_type != REG_DWORD {
            return None;
        }
        Some(data)
    }

    fn query_open_reg_string(hkey: HKEY, value_name: &str) -> Option<String> {
        let value_w = to_wide(value_name);
        let mut value_type = REG_VALUE_TYPE::default();
        let mut byte_len: u32 = 0;
        // SAFETY: First `RegQueryValueExW` call queries required buffer size in `byte_len`.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut value_type),
                None,
                Some(&mut byte_len),
            )
        };
        if status.is_err() || byte_len == 0 || (value_type != REG_SZ && value_type != REG_EXPAND_SZ)
        {
            return None;
        }

        let mut buf = vec![0u8; byte_len as usize];
        // SAFETY: `buf` has length `byte_len` and receives the UTF-16 registry string value.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut value_type),
                Some(buf.as_mut_ptr()),
                Some(&mut byte_len),
            )
        };
        if status.is_err() {
            return None;
        }

        let wide: Vec<u16> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&chunk| u16::from_ne_bytes(chunk))
            .collect();
        Some(from_wide_slice(&wide))
    }
}

// ============================================================================
// Unit & Live Non-Destructive Smoke Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_parse_winget_upgrade_table_handles_spinners_truncation_and_footers() {
        let sample = "\u{feff}   - \r   \\ \rName                                  Id                              Version         Available       Source\r\n\
------------------------------------------------------------------------------------------------------------\r\n\
Git                                   Git.Git                         2.43.0          2.44.0          winget\r\n\
Microsoft Visual Studio Code          Microsoft.VisualStudioCode      1.86.2          1.87.0          winget\r\n\
7-Zip 23.01 (x64)                     7zip.7zip                       < 23.01         24.01           winget\r\n\
Very Long Truncated Application NamÃ¢â‚¬Â¦  Vendor.LongAppId                1.0.0           1.2.3           msstore\r\n\
4 upgrades available.\r\n\
\r\n\
The following packages have an upgrade available, but require explicit targeting for upgrade:\r\n\
Name                   Id                    Version   Available  Source\r\n\
------------------------------------------------------------------------\r\n\
Pinned Tool            Vendor.PinnedTool     2.0.0     2.5.0      winget\r\n";

        let parsed = parse_winget_upgrade_table(sample);
        assert_eq!(parsed.len(), 5);

        assert_eq!(parsed[0].name, "Git");
        assert_eq!(parsed[0].id, "Git.Git");
        assert_eq!(parsed[0].version, "2.43.0");
        assert_eq!(parsed[0].available_version.as_deref(), Some("2.44.0"));
        assert_eq!(parsed[0].manager, "winget");
        assert_eq!(parsed[0].origin, "winget");
        assert!(parsed[0].update_available);

        assert_eq!(parsed[1].name, "Microsoft Visual Studio Code");
        assert_eq!(parsed[1].id, "Microsoft.VisualStudioCode");

        assert_eq!(parsed[2].name, "7-Zip 23.01 (x64)");
        assert_eq!(parsed[2].version, "< 23.01");
        assert_eq!(parsed[2].available_version.as_deref(), Some("24.01"));

        assert_eq!(parsed[3].id, "Vendor.LongAppId");
        assert_eq!(parsed[3].origin, "msstore");

        assert_eq!(parsed[4].id, "Vendor.PinnedTool");
        assert_eq!(parsed[4].available_version.as_deref(), Some("2.5.0"));
    }

    #[test]
    fn unit_parse_winget_upgrade_table_handles_empty_and_no_updates() {
        assert!(parse_winget_upgrade_table("").is_empty());
        assert!(
            parse_winget_upgrade_table("No installed package found matching input criteria.\r\n")
                .is_empty()
        );
        assert!(parse_winget_upgrade_table("No applicable upgrade found.\r\n").is_empty());
    }

    #[test]
    fn unit_parse_wu_timestamp_ms_parses_registry_and_iso_formats() {
        // Exact Unix epoch.
        assert_eq!(parse_wu_timestamp_ms("1970-01-01 00:00:00"), Some(0));

        // 2024-01-01T00:00:00Z == 1_704_067_200_000 ms.
        assert_eq!(
            parse_wu_timestamp_ms("2024-01-01 00:00:00"),
            Some(1_704_067_200_000)
        );
        assert_eq!(
            parse_wu_timestamp_ms("2024-01-01T00:00:00Z"),
            Some(1_704_067_200_000)
        );

        // Leap day 2024-02-29 12:34:56.789Z.
        // 2024-02-29 is 59 days after 2024-01-01:
        // 1_704_067_200 + 59*86400 + 12*3600 + 34*60 + 56 = 1_709_210_096 s.
        assert_eq!(
            parse_wu_timestamp_ms("2024-02-29T12:34:56.789Z"),
            Some(1_709_210_096_789)
        );

        // Timezone offset (+02:00 subtracts 2h to UTC).
        assert_eq!(
            parse_wu_timestamp_ms("2024-01-01T02:00:00+02:00"),
            Some(1_704_067_200_000)
        );

        // Invalid / non-leap / pre-1970 inputs rejected cleanly.
        assert_eq!(parse_wu_timestamp_ms(""), None);
        assert_eq!(parse_wu_timestamp_ms("2025-02-29 00:00:00"), None);
        assert_eq!(parse_wu_timestamp_ms("1969-12-31 23:59:59"), None);
        assert_eq!(parse_wu_timestamp_ms("not-a-timestamp"), None);
        assert_eq!(parse_wu_timestamp_ms("2026-13-01 00:00:00"), None);
    }

    #[test]
    fn unit_interpret_wu_au_policy_defaults_and_overrides() {
        assert_eq!(
            interpret_wu_au_policy(None, None),
            (Some(true), Some("Windows Update (Automatic)".into()))
        );
        assert_eq!(
            interpret_wu_au_policy(Some(1), Some(4)),
            (
                Some(false),
                Some("Disabled by policy (NoAutoUpdate=1)".into())
            )
        );
        assert_eq!(
            interpret_wu_au_policy(Some(0), Some(2)),
            (
                Some(false),
                Some("Notify before download (AUOptions=2)".into())
            )
        );
        assert_eq!(
            interpret_wu_au_policy(Some(0), Some(4)),
            (
                Some(true),
                Some("Windows Update (Scheduled automatic install, AUOptions=4)".into())
            )
        );
    }

    #[test]
    fn batch_validates_all_ids_before_running_and_previews_every_command() {
        let args = ["Gyan.FFmpeg".into(), "smartmontools.smartmontools".into()];
        let preview = install_batch(&args, true, |_| panic!("live action on dry run")).unwrap();
        let commands = preview.native_action.unwrap();
        assert_eq!(commands.lines().count(), 2);
        assert!(commands.contains("--id smartmontools.smartmontools "));
        assert!(install_batch(&["First".into(), "-flag".into()], false, |_| panic!()).is_err());
        let mut seen = Vec::new();
        let result = install_batch(&args, false, |plan| {
            seen.push(plan.package.clone().unwrap());
            let mut item = dry_run_package_receipt(&plan);
            item.outcome = "applied".into();
            Ok(item)
        })
        .unwrap();
        assert_eq!(seen, args);
        assert_eq!(result.outcome, "applied");
    }

    #[test]
    fn unit_package_action_plans_and_validation() {
        let refresh = build_package_action_plan("refresh", &[]).expect("refresh plan");
        assert_eq!(refresh.native_action, "winget source update");
        let refresh_receipt = dry_run_package_receipt(&refresh);
        assert!(refresh_receipt.dry_run);
        assert_eq!(refresh_receipt.outcome, "planned_dry_run");

        let upgrade = build_package_action_plan("upgrade", &[]).expect("upgrade plan");
        assert_eq!(
            upgrade.native_action,
            "winget upgrade --all --silent --accept-package-agreements --accept-source-agreements"
        );

        let install = build_package_action_plan("install", &["Microsoft.PowerToys".into()])
            .expect("install plan");
        assert_eq!(
            install.native_action,
            "winget install --exact --id Microsoft.PowerToys --silent --accept-package-agreements --accept-source-agreements"
        );

        let remove = build_package_action_plan("remove", &["Git.Git".into()]).expect("remove plan");
        assert_eq!(
            remove.native_action,
            "winget uninstall --exact --id Git.Git --silent"
        );

        // Injection / flag / empty name rejections.
        assert!(build_package_action_plan("install", &[]).is_err());
        assert!(build_package_action_plan("install", &["--force".into()]).is_err());
        assert!(build_package_action_plan("remove", &["foo; calc.exe".into()]).is_err());
        assert!(matches!(
            build_package_action_plan("bogus", &[]),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
    }

    #[test]
    fn unit_update_check_and_run_dry_run_and_elevation_gate() {
        let job_mgr = UpdateJobManager::new();

        let check_plan = execute_system_update_check(false, true).expect("update.check dry-run");
        assert!(check_plan.dry_run);
        assert_eq!(check_plan.outcome, "planned_dry_run");
        assert_eq!(check_plan.namespace, "system.update.check");

        let run_plan = execute_system_update_run(false, &job_mgr, UpdateScope::All, false, true)
            .expect("update.run dry-run");
        assert!(run_plan.dry_run);
        assert_eq!(run_plan.outcome, "planned_dry_run");
        assert!(run_plan.elevation_required);
        assert!(!job_mgr.is_running());

        // Firmware scope omits winget from native_action plan.
        let fw_action = build_update_run_native_action(UpdateScope::Firmware, true);
        assert!(fw_action.contains("UsoClient.exe"));
        assert!(!fw_action.contains("winget"));

        let sw_action = build_update_run_native_action(UpdateScope::Software, true);
        assert!(sw_action.contains("winget upgrade --all"));

        // Non-elevated live update.run must fail upfront without starting a job.
        let err = execute_system_update_run(false, &job_mgr, UpdateScope::All, false, false)
            .expect_err("non-elevated live update.run must fail");
        assert!(err.to_string().to_ascii_lowercase().contains("elevation"));
        assert!(!job_mgr.is_running());
    }

    #[test]
    fn live_list_installed_packages_and_system_update_status_smoke() {
        let managers = detect_package_managers();
        assert!(
            managers
                .iter()
                .any(|m| m.name == "windows-registry" && m.supports_query),
            "windows-registry manager must always be reported"
        );

        let t0 = Instant::now();
        let pkgs = list_installed_packages();
        let elapsed = t0.elapsed();
        assert!(
            !pkgs.is_empty(),
            "expected installed packages from Windows Uninstall Registry"
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "Win32 Uninstall Registry enumeration should be fast, took {elapsed:?}"
        );
        for pkg in &pkgs {
            assert!(!pkg.id.is_empty());
            assert!(!pkg.name.is_empty());
            assert_eq!(pkg.manager, "windows-registry");
            assert!(matches!(pkg.arch.as_str(), "x64" | "x86" | "user"));
        }

        let power_scheduler = PowerActionScheduler::new();
        let job_mgr = UpdateJobManager::new();
        let status = read_system_update_status(&power_scheduler, &job_mgr);
        assert!(status.supports_run);
        assert!(status.tracks.iter().any(|t| t == "windows-update"));
        assert!(status.tracks.iter().any(|t| t == "drivers"));
        assert!(status.tracks.iter().any(|t| t == "firmware"));
        assert!(status.active_job.is_none());
    }

    #[test]
    fn live_windows_adapter_packages_and_update_capabilities_and_engine_smoke() {
        use s2_engine::{MetaAdapter, PackagesAdapter};
        let adapter = crate::WindowsAdapter::new();
        let caps = adapter.namespace_capabilities();
        for expected in [
            "system.package.inventory",
            "system.package.updates",
            "system.package.manager.inventory",
            "system.package.refresh",
            "system.update",
            "system.update.check",
            "system.update.apply",
        ] {
            assert!(
                caps.iter().any(|c| c.namespace == expected),
                "missing Slice 2 capability descriptor `{expected}`"
            );
        }

        let managers = adapter
            .package_managers()
            .expect("adapter.package_managers");
        assert!(!managers.is_empty());

        let pkgs = adapter
            .namespace_packages()
            .expect("adapter.namespace_packages");
        assert!(!pkgs.is_empty());

        let upd = adapter
            .system_update_status()
            .expect("adapter.system_update_status");
        assert!(upd.supports_run);

        let engine =
            s2_engine::S2Engine::isolated(std::sync::Arc::new(crate::WindowsAdapter::new()));
        assert!(matches!(
            engine
                .execute_str("get package.manager.inventory")
                .expect("get package.manager.inventory"),
            s2_engine::S2Response::QueryResult { .. }
        ));
        assert!(matches!(
            engine.execute_str("get update").expect("get update"),
            s2_engine::S2Response::NamespaceRead(_)
        ));
        assert!(matches!(
            engine
                .execute_str("run update.apply scope=software --dry-run")
                .expect("dry-run update.apply"),
            s2_engine::S2Response::NamespaceReceipt(r) if r.dry_run && r.outcome == "planned_dry_run"
        ));
    }
}
