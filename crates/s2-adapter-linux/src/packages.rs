//! Native Linux software package & whole-machine update orchestration (`#![forbid(unsafe_code)]`):
//! - `system.package.*` (`apt`, `pacman`, `apk`, `xbps`, `rpm-ostree`, `nix`, plus secondary `flatpak`)
//! - `system.update.*` (auto-update timer/stamp probes, `fwupdmgr` firmware JSON, read-only checks,
//!   and single-flight async orchestrated upgrades via [`UpdateJobManager`])
//!
//! Cross-platform Rust planners use isolated system python3-apt helpers for
//! transactions that require native cache and repository proofs.

mod adapter;

fn pinned<T: serde::de::DeserializeOwned>(request: serde_json::Value) -> Result<T, S2Error> {
    #[cfg(unix)]
    {
        let mut command = Command::new("/usr/bin/python3");
        command
            .args(["-I", "-c", include_str!("packages/apt_selected.py")])
            .envs(C_LOCALE_ENV.iter().copied());
        s2_engine::adapter::update_probe(command, s2_engine::finite::unix_pipe, request)
    }
    #[cfg(not(unix))]
    {
        let _ = request;
        Err(s2_engine::adapter::unsupported_updates("apt"))
    }
}

#[cfg(any(unix, test))]
mod security;

#[cfg(unix)]
use crate::command::command_in_path;
use crate::identity::InitSystem;
use crate::power::{detect_reboot_required_from, native_power_command};
use s2_engine::{
    PowerActionScheduler, S2Error, UpdateJobManager, UpdatePlan, UpdateProof, UpdateStep,
};
use s2_spec::{
    FirmwareUpdateItem, NamespaceReceipt, PackageManagerInfo, PackageParadigm, PackageRecord,
    SystemUpdateStatus, UpdateScope, validate_package_name,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant, UNIX_EPOCH};

#[cfg(unix)]
const PKG_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(unix)]
const PKG_CHECK_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(unix)]
const FWUPD_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(unix)]
const TIMER_PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
#[cfg(unix)]
const PKG_ACTION_TIMEOUT: Duration = Duration::from_secs(300);
#[cfg(unix)]
const UPDATE_STEP_TIMEOUT: Duration = Duration::from_secs(900);
#[cfg(unix)]
const MAX_PKG_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
#[cfg(unix)]
const C_LOCALE_ENV: &[(&str, &str)] = &[("LC_ALL", "C"), ("LANG", "C")];

// ============================================================================
// PACKAGE MANAGER DETECTION & BACKEND LABELS
// ============================================================================

/// Pure signals describing which package managers & firmware tools exist on a Linux host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageProbeSignals {
    pub has_rpm_ostree: bool,
    pub is_nixos: bool,
    pub is_guix_system: bool,
    pub has_apt: bool,
    pub has_pacman: bool,
    pub has_apk: bool,
    pub has_xbps: bool,
    pub has_flatpak: bool,
    pub has_fwupdmgr: bool,
    pub has_checkupdates: bool,
    pub has_python_apt: bool,
}

/// Pure deterministic mapping from [`PackageProbeSignals`] to detected [`PackageManagerInfo`]s.
///
/// Primary managers are ordered with atomic/declarative ecosystems first (`rpm-ostree`, `guix`, `nix`),
/// followed by imperative ecosystems (`apt`, `pacman`, `apk`, `xbps`), and secondary `flatpak`
/// appended whenever present alongside the host OS manager.
pub fn detect_package_managers_from_signals(sig: &PackageProbeSignals) -> Vec<PackageManagerInfo> {
    let mut out = Vec::new();

    if sig.has_rpm_ostree {
        out.push(PackageManagerInfo {
            name: "rpm-ostree".into(),
            paradigm: PackageParadigm::ImageAtomic,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some(
                "Atomic OSTree image manager (upgrades stage for next boot; package layering via `rpm-ostree install`)"
                    .into(),
            ),
        });
    }

    if sig.is_guix_system {
        out.push(PackageManagerInfo {
            name: "guix".into(),
            paradigm: PackageParadigm::Declarative,
            supports_query: true,
            supports_updates_check: false,
            supports_upgrade: false,
            supports_install_remove: false,
            detail: Some("Guix System uses a declarative system profile. Review the operating-system definition and channels before guix system reconfigure.".into()),
        });
    }
    if sig.is_nixos {
        out.push(PackageManagerInfo {
            name: "nix".into(),
            paradigm: PackageParadigm::Declarative,
            supports_query: true,
            supports_updates_check: false,
            supports_upgrade: false,
            supports_install_remove: false,
            detail: Some(
                "Declarative NixOS system; edit `/etc/nixos/configuration.nix` (or flake) and run `sudo nixos-rebuild switch`"
                    .into(),
            ),
        });
    }

    if sig.has_apt {
        out.push(PackageManagerInfo {
            name: "apt".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some("Debian/Ubuntu APT package manager (`dpkg-query` + `apt-get`)".into()),
        });
    }

    if sig.has_pacman {
        out.push(PackageManagerInfo {
            name: "pacman".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some(
                "Arch/CachyOS pacman package manager (read-only update checks via `checkupdates`/`pacman -Qu`)"
                    .into(),
            ),
        });
    }

    if sig.has_apk {
        out.push(PackageManagerInfo {
            name: "apk".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some("Alpine Linux apk-tools package manager".into()),
        });
    }

    if sig.has_xbps {
        out.push(PackageManagerInfo {
            name: "xbps".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some(
                "Void Linux XBPS package manager (`xbps-query` / `xbps-install` / `xbps-remove`)"
                    .into(),
            ),
        });
    }

    if sig.has_flatpak {
        out.push(PackageManagerInfo {
            name: "flatpak".into(),
            paradigm: PackageParadigm::Imperative,
            supports_query: true,
            supports_updates_check: true,
            supports_upgrade: true,
            supports_install_remove: true,
            detail: Some(
                "Sandboxed desktop application manager (secondary alongside OS package manager)"
                    .into(),
            ),
        });
    }

    out
}

/// Probes live package manager & firmware tool binaries on the host.
pub fn probe_package_signals() -> PackageProbeSignals {
    #[cfg(unix)]
    {
        let has_rpm_ostree = command_in_path("rpm-ostree")
            && (Path::new("/ostree/deploy").exists() || Path::new("/run/ostree-booted").exists());
        let is_nixos = crate::hostname::detect_is_nixos();
        let has_apt =
            command_in_path("dpkg-query") && (command_in_path("apt-get") || command_in_path("apt"));
        let has_pacman = command_in_path("pacman");
        let has_apk = command_in_path("apk");
        let has_xbps = command_in_path("xbps-query");
        let has_flatpak = command_in_path("flatpak");
        let has_fwupdmgr = command_in_path("fwupdmgr");
        let has_checkupdates = command_in_path("checkupdates");
        let has_python_apt = std::path::Path::new("/usr/bin/python3").is_file()
            && std::path::Path::new("/usr/lib/python3/dist-packages/apt/__init__.py").is_file();
        PackageProbeSignals {
            has_rpm_ostree,
            is_nixos,
            is_guix_system: Path::new("/run/current-system/profile/bin/guix").is_file()
                && InitSystem::detect() == InitSystem::Shepherd,
            has_apt,
            has_pacman,
            has_apk,
            has_xbps,
            has_flatpak,
            has_fwupdmgr,
            has_checkupdates,
            has_python_apt,
        }
    }
    #[cfg(not(unix))]
    {
        PackageProbeSignals::default()
    }
}

/// Detects available Linux package managers on the live host (`system.package.manager.inventory`).
pub fn detect_package_managers() -> Vec<PackageManagerInfo> {
    detect_package_managers_from_signals(&probe_package_signals())
}

/// Returns `true` if `fwupdmgr` is installed on the host.
pub fn has_fwupdmgr() -> bool {
    #[cfg(unix)]
    {
        command_in_path("fwupdmgr")
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Canonical backend label for `system.package.*` given detected managers.
pub fn packages_backend_for(managers: &[PackageManagerInfo]) -> String {
    if managers.is_empty() {
        return "linux/packages".into();
    }
    let names: Vec<&str> = managers.iter().map(|m| m.name.as_str()).collect();
    format!("linux/{}", names.join("+"))
}

/// Canonical backend label for `system.update.*` given detected managers and `fwupdmgr` availability.
pub fn update_backend_for(managers: &[PackageManagerInfo], has_fwupd: bool) -> String {
    let mut parts: Vec<&str> = managers.iter().map(|m| m.name.as_str()).collect();
    if has_fwupd {
        parts.push("fwupd");
    }
    if parts.is_empty() {
        "linux/update".into()
    } else {
        format!("linux/{}", parts.join("+"))
    }
}

/// Returns `(supports_upgrade, supports_install_remove)` based on the primary detected manager.
pub fn primary_mutation_support(managers: &[PackageManagerInfo]) -> (bool, bool) {
    match managers.first() {
        Some(primary) => (primary.supports_upgrade, primary.supports_install_remove),
        None => (false, false),
    }
}

/// Returns whether `system.update.install` is supported on this host.
///
/// Declarative NixOS reports `false` honestly because whole-machine updates are managed via
/// `/etc/nixos/configuration.nix` and `nixos-rebuild`.
pub fn supports_update_run(managers: &[PackageManagerInfo]) -> bool {
    managers.first().is_some_and(|m| m.supports_upgrade)
}

#[cfg(unix)]
fn default_host_arch() -> &'static str {
    std::env::consts::ARCH
}

// ============================================================================
// INSTALLED PACKAGE PARSERS (PURE, CROSS-PLATFORM UNIT-TESTABLE)
// ============================================================================

/// Parses `dpkg-query -W -f=${Package}\t${Version}\t${Architecture}\t${binary:Summary}\n` output.
pub fn parse_dpkg_query_installed(
    output: &str,
    manual_pkgs: Option<&BTreeSet<String>>,
) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let name = parts.next().unwrap_or("").trim();
        let version = parts.next().unwrap_or("").trim();
        let arch = parts.next().unwrap_or("").trim();
        let summary = parts.next().unwrap_or("").trim();

        if name.is_empty() || version.is_empty() {
            continue;
        }
        let base_id = format!("apt:{name}");
        let id = if seen_ids.insert(base_id.clone()) {
            base_id
        } else {
            let disambig = format!("apt:{name}:{arch}");
            seen_ids.insert(disambig.clone());
            disambig
        };
        let origin = match manual_pkgs {
            Some(set) if set.contains(name) => "explicit",
            Some(_) => "dependency",
            None => "system",
        };
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: "apt".into(),
            arch: arch.to_owned(),
            summary: summary.to_owned(),
            update_available: false,
            security: false,
            origin: origin.into(),
        });
    }
    records
}

/// Parses `pacman -Q` (plus optional `pacman -Qe` for `"explicit"` vs `"dependency"` origin).
pub fn parse_pacman_installed(
    all_output: &str,
    explicit_output: Option<&str>,
    default_arch: &str,
) -> Vec<PackageRecord> {
    let explicit_set: Option<BTreeSet<String>> = explicit_output.map(|raw| {
        raw.lines()
            .filter_map(|l| l.split_whitespace().next())
            .map(str::to_owned)
            .collect()
    });

    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in all_output.lines() {
        let mut iter = line.split_whitespace();
        let Some(name) = iter.next() else {
            continue;
        };
        let Some(version) = iter.next() else {
            continue;
        };
        let id = format!("pacman:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        let origin = match &explicit_set {
            Some(set) if set.contains(name) => "explicit",
            Some(_) => "dependency",
            None => "system",
        };
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: "pacman".into(),
            arch: default_arch.to_owned(),
            summary: String::new(),
            update_available: false,
            security: false,
            origin: origin.into(),
        });
    }
    records
}

/// Splits an Alpine APK `<name>-<version>-r<rev>` token into `(name, version)`.
pub fn split_apk_pkgver(raw: &str) -> Option<(&str, &str)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((before_rev, rev)) = s.rsplit_once('-')
        && rev.starts_with('r')
        && rev.len() > 1
        && rev[1..].bytes().all(|b| b.is_ascii_digit())
        && let Some((name, _ver)) = before_rev.rsplit_once('-')
        && !name.is_empty()
    {
        return Some((name, &s[name.len() + 1..]));
    }
    for (idx, _) in s.rmatch_indices('-') {
        if idx > 0 && s.as_bytes().get(idx + 1).is_some_and(u8::is_ascii_digit) {
            return Some((&s[..idx], &s[idx + 1..]));
        }
    }
    None
}

/// Parses `apk list --installed` output on Alpine Linux.
pub fn parse_apk_installed(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let Some(pkgver) = iter.next() else {
            continue;
        };
        let Some((name, version)) = split_apk_pkgver(pkgver) else {
            continue;
        };
        let arch = iter.next().unwrap_or("").to_owned();
        let id = format!("apk:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        // Extract optional license `(Apache-2.0)` or origin `{origin}` for summary context.
        let summary = if let Some(open) = trimmed.find('(')
            && let Some(close) = trimmed[open + 1..].find(')')
        {
            trimmed[open + 1..open + 1 + close].trim().to_owned()
        } else {
            String::new()
        };
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: "apk".into(),
            arch,
            summary,
            update_available: false,
            security: false,
            origin: "system".into(),
        });
    }
    records
}

/// Parses `xbps-query -l` (plus optional `xbps-query -m` manual list) on Void Linux.
pub fn parse_xbps_installed(
    output: &str,
    manual_output: Option<&str>,
    default_arch: &str,
) -> Vec<PackageRecord> {
    let manual_set: Option<BTreeSet<String>> = manual_output.map(|raw| {
        raw.lines()
            .filter_map(|l| {
                let tok = l.trim();
                if tok.is_empty() {
                    return None;
                }
                tok.rsplit_once('-').map(|(n, _)| n.to_owned())
            })
            .collect()
    });

    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((status, rest)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        if status.len() != 2 || !status.bytes().all(|b| b.is_ascii_alphabetic()) {
            continue;
        }
        let rest = rest.trim_start();
        let (pkgver, summary) = match rest.split_once(char::is_whitespace) {
            Some((pv, sum)) => (pv.trim(), sum.trim()),
            None => (rest, ""),
        };
        let Some((name, version)) = pkgver.rsplit_once('-') else {
            continue;
        };
        if name.is_empty() || version.is_empty() {
            continue;
        }
        let id = format!("xbps:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        let origin = match &manual_set {
            Some(set) if set.contains(name) => "explicit",
            Some(_) => "dependency",
            None => "system",
        };
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: "xbps".into(),
            arch: default_arch.to_owned(),
            summary: summary.to_owned(),
            update_available: false,
            security: false,
            origin: origin.into(),
        });
    }
    records
}

/// Parses `rpm -qa --qf %{NAME}\t%{VERSION}-%{RELEASE}\t%{ARCH}\t%{SUMMARY}\n` output.
pub fn parse_rpm_installed(output: &str, manager: &str, origin: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let name = parts.next().unwrap_or("").trim();
        let version = parts.next().unwrap_or("").trim();
        let arch = parts.next().unwrap_or("").trim();
        let summary = parts.next().unwrap_or("").trim();

        if name.is_empty() || version.is_empty() {
            continue;
        }
        let base_id = format!("{manager}:{name}");
        let id = if seen.insert(base_id.clone()) {
            base_id
        } else {
            let disambig = format!("{manager}:{name}:{arch}");
            seen.insert(disambig.clone());
            disambig
        };
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: manager.to_owned(),
            arch: arch.to_owned(),
            summary: summary.to_owned(),
            update_available: false,
            security: false,
            origin: origin.to_owned(),
        });
    }
    records
}

/// Parses `flatpak list --app --columns=application,version,arch,description` output.
pub fn parse_flatpak_installed(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let app_id = parts.next().unwrap_or("").trim();
        let version = parts.next().unwrap_or("").trim();
        let arch = parts.next().unwrap_or("").trim();
        let description = parts.next().unwrap_or("").trim();

        if app_id.is_empty() || app_id.eq_ignore_ascii_case("Application ID") {
            continue;
        }
        let id = format!("flatpak:{app_id}");
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(PackageRecord {
            id,
            name: app_id.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: "flatpak".into(),
            arch: arch.to_owned(),
            summary: description.to_owned(),
            update_available: false,
            security: false,
            origin: "explicit".into(),
        });
    }
    records
}

/// Splits a Nix derivation name (`<name>-<version>`) using Nix's `parseDrvName` rule:
/// the first `-` followed by an ASCII digit marks the version boundary.
pub fn split_nix_drv_name(drv: &str) -> (&str, &str) {
    let bytes = drv.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'-' && idx > 0 && bytes.get(idx + 1).is_some_and(u8::is_ascii_digit) {
            return (&drv[..idx], &drv[idx + 1..]);
        }
    }
    (drv, "declarative")
}

/// Parses `nix-store -q --references /run/current-system/sw` output by stripping the 32-char
/// store hash prefix and splitting `<name>-<version>` with `origin = "declarative"`.
pub fn parse_nix_store_references(output: &str, default_arch: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
        let drv = if base.len() > 33
            && base.as_bytes()[32] == b'-'
            && base[..32].bytes().all(|b| b.is_ascii_alphanumeric())
        {
            &base[33..]
        } else {
            base
        };
        if drv.is_empty() {
            continue;
        }
        let (name, version) = split_nix_drv_name(drv);
        if name.is_empty() {
            continue;
        }
        let id = format!("nix:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: version.to_owned(),
            available_version: None,
            manager: "nix".into(),
            arch: default_arch.to_owned(),
            summary: String::new(),
            update_available: false,
            security: false,
            origin: "declarative".into(),
        });
    }
    records
}

// ============================================================================
// PENDING UPDATE PARSERS (STRICTLY READ-ONLY, PURE UNIT-TESTABLE)
// ============================================================================

/// Parses `apt list --upgradable` output, flagging `security = true` when a line mentions `-security`.
pub fn parse_apt_upgradable(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Listing") || trimmed.starts_with("WARNING:") {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let Some(pkg_suite) = iter.next() else {
            continue;
        };
        let Some((name, suite)) = pkg_suite.split_once('/') else {
            continue;
        };
        let Some(avail_ver) = iter.next() else {
            continue;
        };
        let arch = iter.next().unwrap_or("");
        if name.is_empty() || avail_ver.is_empty() {
            continue;
        }
        let current_ver = trimmed
            .split_once("upgradable from:")
            .and_then(|(_, after)| after.split(']').next())
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let security = suite.to_ascii_lowercase().contains("-security")
            || trimmed.to_ascii_lowercase().contains("-security");
        let id = format!("apt:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: current_ver,
            available_version: Some(avail_ver.to_owned()),
            manager: "apt".into(),
            arch: arch.to_owned(),
            summary: suite.to_owned(),
            update_available: true,
            security,
            origin: "system".into(),
        });
    }
    records
}

/// Parses `checkupdates` or `pacman -Qu` output (`<pkg> <old> -> <new>`), skipping `[ignored]` lines.
pub fn parse_pacman_updates(output: &str, default_arch: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.ends_with("[ignored]") {
            continue;
        }
        let Some((left, right)) = trimmed.split_once("->") else {
            continue;
        };
        let mut left_parts = left.split_whitespace();
        let Some(name) = left_parts.next() else {
            continue;
        };
        let Some(current_ver) = left_parts.next() else {
            continue;
        };
        let Some(avail_ver) = right.split_whitespace().next() else {
            continue;
        };
        let id = format!("pacman:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: current_ver.to_owned(),
            available_version: Some(avail_ver.to_owned()),
            manager: "pacman".into(),
            arch: default_arch.to_owned(),
            summary: String::new(),
            update_available: true,
            security: false,
            origin: "system".into(),
        });
    }
    records
}

/// Parses `apk list --upgradable` output on Alpine Linux.
pub fn parse_apk_upgradable(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let Some(pkgver) = iter.next() else {
            continue;
        };
        let Some((name, avail_ver)) = split_apk_pkgver(pkgver) else {
            continue;
        };
        let arch = iter.next().unwrap_or("").to_owned();
        let current_ver = trimmed
            .split_once("upgradable from:")
            .and_then(|(_, after)| after.split(']').next())
            .map(str::trim)
            .map(|old_pv| {
                old_pv
                    .strip_prefix(&format!("{name}-"))
                    .or_else(|| split_apk_pkgver(old_pv).map(|(_, v)| v))
                    .unwrap_or(old_pv)
                    .to_owned()
            })
            .unwrap_or_default();
        let id = format!("apk:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: current_ver,
            available_version: Some(avail_ver.to_owned()),
            manager: "apk".into(),
            arch,
            summary: String::new(),
            update_available: true,
            security: false,
            origin: "system".into(),
        });
    }
    records
}

/// Parses `xbps-install -Mun` (dry-run update list) output on Void Linux.
pub fn parse_xbps_updates(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let Some(pkgver) = iter.next() else {
            continue;
        };
        let Some(action) = iter.next() else {
            continue;
        };
        if !matches!(action, "update" | "install" | "downgrade" | "reinstall") {
            continue;
        }
        let arch = iter.next().unwrap_or("").to_owned();
        let Some((name, avail_ver)) = pkgver.rsplit_once('-') else {
            continue;
        };
        if name.is_empty() || avail_ver.is_empty() {
            continue;
        }
        let id = format!("xbps:{name}");
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(PackageRecord {
            id,
            name: name.to_owned(),
            version: String::new(),
            available_version: Some(avail_ver.to_owned()),
            manager: "xbps".into(),
            arch,
            summary: format!("xbps {action}"),
            update_available: true,
            security: false,
            origin: "system".into(),
        });
    }
    records
}

/// Parses `rpm-ostree upgrade --check` output into pending package or atomic image update records.
pub fn parse_rpm_ostree_check(output: &str, default_arch: &str) -> Vec<PackageRecord> {
    if output.to_ascii_lowercase().contains("no upgrade available") {
        return Vec::new();
    }

    let mut in_available = false;
    let mut in_upgraded = false;
    let mut version: Option<String> = None;
    let mut sec_advisories: Option<String> = None;
    let mut diff_summary: Option<String> = None;
    let mut pkg_records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("AvailableUpdate:") {
            in_available = true;
            in_upgraded = false;
            continue;
        }
        if !in_available {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Version:") {
            in_upgraded = false;
            let val = rest.split_whitespace().next().unwrap_or("").trim();
            if !val.is_empty() {
                version = Some(val.to_owned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("SecAdvisories:") {
            in_upgraded = false;
            let val = rest.trim();
            if !val.is_empty() && !val.eq_ignore_ascii_case("none") && val != "0" {
                sec_advisories = Some(val.to_owned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Diff:") {
            in_upgraded = false;
            let val = rest.trim();
            if !val.is_empty() {
                diff_summary = Some(val.to_owned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Upgraded:") {
            in_upgraded = true;
            if let Some(rec) = parse_rpm_ostree_upgraded_line(rest.trim(), default_arch, &mut seen)
            {
                pkg_records.push(rec);
            }
        } else if trimmed.contains(':') && !trimmed.contains("->") {
            in_upgraded = false;
        } else if in_upgraded
            && let Some(rec) = parse_rpm_ostree_upgraded_line(trimmed, default_arch, &mut seen)
        {
            pkg_records.push(rec);
        }
    }

    let has_security = sec_advisories.is_some();
    if !pkg_records.is_empty() {
        // Image advisories have no package-level attribution in this diff.
        return pkg_records;
    }

    if let Some(avail_ver) = version {
        let mut details = Vec::new();
        if let Some(d) = diff_summary {
            details.push(d);
        }
        if let Some(s) = sec_advisories {
            details.push(format!("SecAdvisories: {s}"));
        }
        let summary = if details.is_empty() {
            "Pending atomic OSTree OS image upgrade".into()
        } else {
            format!("OSTree image update ({})", details.join("; "))
        };
        return vec![PackageRecord {
            id: "rpm-ostree:os-image".into(),
            name: "os-image".into(),
            version: "booted".into(),
            available_version: Some(avail_ver),
            manager: "rpm-ostree".into(),
            arch: default_arch.to_owned(),
            summary,
            update_available: true,
            security: has_security,
            origin: "image".into(),
        }];
    }

    Vec::new()
}

fn parse_rpm_ostree_upgraded_line(
    line: &str,
    default_arch: &str,
    seen: &mut BTreeSet<String>,
) -> Option<PackageRecord> {
    let (left, right) = line.split_once("->")?;
    let mut left_iter = left.split_whitespace();
    let name = left_iter.next()?;
    let current_ver = left_iter.next()?;
    let avail_ver = right.split_whitespace().next()?;
    let id = format!("rpm-ostree:{name}");
    if !seen.insert(id.clone()) {
        return None;
    }
    Some(PackageRecord {
        id,
        name: name.to_owned(),
        version: current_ver.to_owned(),
        available_version: Some(avail_ver.to_owned()),
        manager: "rpm-ostree".into(),
        arch: default_arch.to_owned(),
        summary: "OSTree image package upgrade".into(),
        update_available: true,
        security: false,
        origin: "image".into(),
    })
}

/// Parses `flatpak remote-ls --updates --columns=application,version,arch,description` output.
pub fn parse_flatpak_updates(output: &str) -> Vec<PackageRecord> {
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();

    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let app_id = parts.next().unwrap_or("").trim();
        let avail_ver = parts.next().unwrap_or("").trim();
        let arch = parts.next().unwrap_or("").trim();
        let description = parts.next().unwrap_or("").trim();

        if app_id.is_empty() || app_id.eq_ignore_ascii_case("Application ID") {
            continue;
        }
        let id = format!("flatpak:{app_id}");
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(PackageRecord {
            id,
            name: app_id.to_owned(),
            version: String::new(),
            available_version: if avail_ver.is_empty() {
                Some("latest".into())
            } else {
                Some(avail_ver.to_owned())
            },
            manager: "flatpak".into(),
            arch: arch.to_owned(),
            summary: description.to_owned(),
            update_available: true,
            security: false,
            origin: "explicit".into(),
        });
    }
    records
}

// ============================================================================
// FIRMWARE PARSER (`fwupdmgr get-updates --json`)
// ============================================================================

fn strip_simple_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Pure unit-testable parser for `fwupdmgr get-updates --json` output.
pub fn parse_fwupdmgr_updates_json(raw: &str) -> Option<Vec<FirmwareUpdateItem>> {
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let devices = val.get("Devices").unwrap_or(&val).as_array()?;
    let mut out = Vec::new();
    for dev in devices {
        let device = dev
            .get("Name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| dev.get("DeviceId").and_then(|v| v.as_str()))
            .unwrap_or("Unknown firmware device")
            .trim()
            .to_owned();
        let current_version = dev
            .get("Version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        dev.as_object()?;
        let Some(releases) = dev.get("Releases") else {
            continue;
        };
        let releases = releases.as_array()?;
        if releases.is_empty() {
            continue;
        }
        let rel = releases.iter().find(|r| {
            r.get("Version")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty())
        })?;
        let available_version = rel
            .get("Version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        let summary = rel
            .get("Summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                rel.get("Description")
                    .and_then(|v| v.as_str())
                    .map(strip_simple_html)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "Firmware update available".into());

        out.push(FirmwareUpdateItem {
            device,
            current_version,
            available_version,
            summary,
        });
    }
    Some(out)
}

/// Probes pending firmware / UEFI capsule updates via `fwupdmgr get-updates --json` (5s timeout).
pub fn probe_firmware_updates() -> Option<Vec<FirmwareUpdateItem>> {
    #[cfg(unix)]
    {
        if !command_in_path("fwupdmgr") {
            return None;
        }
        match run_pkg_cmd(
            "fwupdmgr",
            &["get-updates", "--json"],
            C_LOCALE_ENV,
            FWUPD_TIMEOUT,
            4 * 1024 * 1024,
        ) {
            Ok(out) if out.exit_code == Some(2) => Some(Vec::new()),
            Ok(out) if out.success => {
                parse_fwupdmgr_updates_json(&String::from_utf8_lossy(&out.stdout))
            }
            _ => None,
        }
    }
    #[cfg(not(unix))]
    {
        None
    }
}

// ============================================================================
// LIVE PACKAGE INVENTORY & READ-ONLY UPDATE QUERIES
// ============================================================================

/// Guix pads four tab-separated fields. A package may have multiple outputs.
#[cfg(any(unix, test))]
fn parse_guix_profile(text: &str, arch: &str) -> Result<Vec<PackageRecord>, S2Error> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut fields = line.split('\t').map(str::trim);
            let (name, version, output, store) = (
                fields.next().unwrap_or_default(),
                fields.next().unwrap_or_default(),
                fields.next().unwrap_or_default(),
                fields.next().unwrap_or_default(),
            );
            if [name, version, output].contains(&"")
                || !store.starts_with("/gnu/store/")
                || fields.next().is_some()
            {
                return Err(S2Error::Adapter(
                    "Invalid Guix system profile record".into(),
                ));
            }
            Ok(PackageRecord {
                id: format!("guix:{name}:{output}:{version}"),
                name: name.into(),
                version: version.into(),
                manager: "guix".into(),
                arch: arch.into(),
                available_version: None,
                security: false,
                update_available: false,
                summary: String::new(),
                origin: "declarative".into(),
            })
        })
        .collect()
}

/// Lists installed software packages across detected host package managers (`system.package.inventory`).
pub fn list_installed_packages() -> Result<Vec<PackageRecord>, S2Error> {
    let sig = probe_package_signals();
    let managers = detect_package_managers_from_signals(&sig);
    if managers.is_empty() {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.package.inventory".into(),
            host: "linux".into(),
            reason: "no supported Linux package manager (`apt`, `pacman`, `apk`, `xbps`, `rpm-ostree`, `guix`, `nix`, `flatpak`) found".into(),
            siblings: vec!["system.package.manager.inventory".into()],
        });
    }

    #[cfg(unix)]
    {
        let arch = default_host_arch();
        let mut all = Vec::new();
        let mut primary_err: Option<String> = None;

        for mgr in &managers {
            match mgr.name.as_str() {
                "apt" => {
                    let out = run_pkg_cmd(
                        "dpkg-query",
                        &[
                            "-W",
                            "-f=${Package}\t${Version}\t${Architecture}\t${binary:Summary}\n",
                        ],
                        C_LOCALE_ENV,
                        PKG_QUERY_TIMEOUT,
                        MAX_PKG_OUTPUT_BYTES,
                    );
                    match out {
                        Ok(o) if o.success => {
                            let manual = if command_in_path("apt-mark") {
                                run_pkg_cmd(
                                    "apt-mark",
                                    &["showmanual"],
                                    C_LOCALE_ENV,
                                    PKG_QUERY_TIMEOUT,
                                    MAX_PKG_OUTPUT_BYTES,
                                )
                                .ok()
                                .filter(|m| m.success)
                                .map(|m| {
                                    String::from_utf8_lossy(&m.stdout)
                                        .lines()
                                        .map(|l| l.trim().to_owned())
                                        .filter(|l| !l.is_empty())
                                        .collect::<BTreeSet<String>>()
                                })
                            } else {
                                None
                            };
                            all.extend(parse_dpkg_query_installed(
                                &String::from_utf8_lossy(&o.stdout),
                                manual.as_ref(),
                            ));
                        }
                        Ok(o) => {
                            primary_err.get_or_insert_with(|| {
                                format!(
                                    "dpkg-query failed: {}",
                                    String::from_utf8_lossy(&o.stderr).trim()
                                )
                            });
                        }
                        Err(e) => {
                            primary_err.get_or_insert(e);
                        }
                    }
                }
                "pacman" => {
                    let out = run_pkg_cmd(
                        "pacman",
                        &["-Q"],
                        C_LOCALE_ENV,
                        PKG_QUERY_TIMEOUT,
                        MAX_PKG_OUTPUT_BYTES,
                    );
                    match out {
                        Ok(o) if o.success => {
                            let explicit = run_pkg_cmd(
                                "pacman",
                                &["-Qe"],
                                C_LOCALE_ENV,
                                PKG_QUERY_TIMEOUT,
                                MAX_PKG_OUTPUT_BYTES,
                            )
                            .ok()
                            .filter(|e| e.success)
                            .map(|e| String::from_utf8_lossy(&e.stdout).into_owned());
                            all.extend(parse_pacman_installed(
                                &String::from_utf8_lossy(&o.stdout),
                                explicit.as_deref(),
                                arch,
                            ));
                        }
                        Ok(o) => {
                            primary_err.get_or_insert_with(|| {
                                format!(
                                    "pacman -Q failed: {}",
                                    String::from_utf8_lossy(&o.stderr).trim()
                                )
                            });
                        }
                        Err(e) => {
                            primary_err.get_or_insert(e);
                        }
                    }
                }
                "apk" => {
                    let out = run_pkg_cmd(
                        "apk",
                        &["list", "--installed"],
                        C_LOCALE_ENV,
                        PKG_QUERY_TIMEOUT,
                        MAX_PKG_OUTPUT_BYTES,
                    );
                    match out {
                        Ok(o) if o.success => {
                            all.extend(parse_apk_installed(&String::from_utf8_lossy(&o.stdout)));
                        }
                        Ok(o) => {
                            primary_err.get_or_insert_with(|| {
                                format!(
                                    "apk list --installed failed: {}",
                                    String::from_utf8_lossy(&o.stderr).trim()
                                )
                            });
                        }
                        Err(e) => {
                            primary_err.get_or_insert(e);
                        }
                    }
                }
                "xbps" => {
                    let out = run_pkg_cmd(
                        "xbps-query",
                        &["-l"],
                        C_LOCALE_ENV,
                        PKG_QUERY_TIMEOUT,
                        MAX_PKG_OUTPUT_BYTES,
                    );
                    match out {
                        Ok(o) if o.success => {
                            let manual = run_pkg_cmd(
                                "xbps-query",
                                &["-m"],
                                C_LOCALE_ENV,
                                PKG_QUERY_TIMEOUT,
                                MAX_PKG_OUTPUT_BYTES,
                            )
                            .ok()
                            .filter(|m| m.success)
                            .map(|m| String::from_utf8_lossy(&m.stdout).into_owned());
                            all.extend(parse_xbps_installed(
                                &String::from_utf8_lossy(&o.stdout),
                                manual.as_deref(),
                                arch,
                            ));
                        }
                        Ok(o) => {
                            primary_err.get_or_insert_with(|| {
                                format!(
                                    "xbps-query -l failed: {}",
                                    String::from_utf8_lossy(&o.stderr).trim()
                                )
                            });
                        }
                        Err(e) => {
                            primary_err.get_or_insert(e);
                        }
                    }
                }
                "rpm-ostree" => {
                    if command_in_path("rpm") {
                        let out = run_pkg_cmd(
                            "rpm",
                            &[
                                "-qa",
                                "--qf",
                                "%{NAME}\t%{VERSION}-%{RELEASE}\t%{ARCH}\t%{SUMMARY}\n",
                            ],
                            C_LOCALE_ENV,
                            PKG_QUERY_TIMEOUT,
                            MAX_PKG_OUTPUT_BYTES,
                        );
                        match out {
                            Ok(o) if o.success => {
                                all.extend(parse_rpm_installed(
                                    &String::from_utf8_lossy(&o.stdout),
                                    "rpm-ostree",
                                    "image",
                                ));
                            }
                            Ok(o) => {
                                primary_err.get_or_insert_with(|| {
                                    format!(
                                        "rpm -qa failed: {}",
                                        String::from_utf8_lossy(&o.stderr).trim()
                                    )
                                });
                            }
                            Err(e) => {
                                primary_err.get_or_insert(e);
                            }
                        }
                    }
                }
                "guix" => {
                    let result = run_pkg_cmd(
                        "/run/current-system/profile/bin/guix",
                        &["package", "-p", "/run/current-system/profile", "-I"],
                        C_LOCALE_ENV,
                        PKG_QUERY_TIMEOUT,
                        MAX_PKG_OUTPUT_BYTES,
                    )
                    .map_err(S2Error::Adapter)?;
                    if !result.success {
                        return Err(S2Error::Adapter(
                            "Cannot read the Guix system profile".into(),
                        ));
                    }
                    all.extend(parse_guix_profile(
                        &String::from_utf8_lossy(&result.stdout),
                        arch,
                    )?);
                }
                "nix" => {
                    if command_in_path("nix-store") {
                        let out = run_pkg_cmd(
                            "nix-store",
                            &["-q", "--references", "/run/current-system/sw"],
                            C_LOCALE_ENV,
                            PKG_QUERY_TIMEOUT,
                            MAX_PKG_OUTPUT_BYTES,
                        );
                        match out {
                            Ok(o) if o.success => {
                                all.extend(parse_nix_store_references(
                                    &String::from_utf8_lossy(&o.stdout),
                                    arch,
                                ));
                            }
                            Ok(o) => {
                                primary_err.get_or_insert_with(|| {
                                    format!(
                                        "nix-store -q --references failed: {}",
                                        String::from_utf8_lossy(&o.stderr).trim()
                                    )
                                });
                            }
                            Err(e) => {
                                primary_err.get_or_insert(e);
                            }
                        }
                    }
                }
                "flatpak" => {
                    if let Ok(o) = run_pkg_cmd(
                        "flatpak",
                        &[
                            "list",
                            "--app",
                            "--columns=application,version,arch,description",
                        ],
                        C_LOCALE_ENV,
                        PKG_QUERY_TIMEOUT,
                        MAX_PKG_OUTPUT_BYTES,
                    ) && o.success
                    {
                        all.extend(parse_flatpak_installed(&String::from_utf8_lossy(&o.stdout)));
                    }
                }
                _ => {}
            }
        }

        if all.is_empty()
            && let Some(err) = primary_err
        {
            return Err(S2Error::Adapter(err));
        }

        // Cross-enrich installed list with pending update metadata best-effort?
        // Keep `system.package.inventory` fast (<200ms) and pure inventory; pending updates live in `system.package.updates`.
        all.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(all)
    }
    #[cfg(not(unix))]
    {
        Ok(Vec::new())
    }
}

/// Enumerates pending software package upgrades (`system.package.updates`), strictly read-only
/// with zero partial-upgrade side effects (never runs `pacman -Sy`).
pub fn list_package_updates() -> Result<Vec<PackageRecord>, S2Error> {
    let sig = probe_package_signals();
    let managers = detect_package_managers_from_signals(&sig);
    if managers.is_empty() {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.package.updates".into(),
            host: "linux".into(),
            reason: "no supported Linux package manager found on PATH".into(),
            siblings: vec!["system.package.manager.inventory".into()],
        });
    }

    #[cfg(unix)]
    {
        let arch = default_host_arch();
        let mut updates = Vec::new();

        for mgr in &managers {
            let (program, args, empty): (&str, &[&str], Option<i32>) = match mgr.name.as_str() {
                "apt" if sig.has_python_apt => {
                    updates.extend(pinned::<Vec<PackageRecord>>(
                        serde_json::json!({"inventory":true}),
                    )?);
                    continue;
                }
                "apt" => ("apt", &["list", "--upgradable"], None),
                "pacman" if sig.has_checkupdates => ("checkupdates", &[], Some(2)),
                "pacman" => ("pacman", &["-Qu"], Some(1)),
                "apk" => ("apk", &["list", "--upgradable"], None),
                "xbps" => ("xbps-install", &["-Mun"], None),
                "rpm-ostree" => ("rpm-ostree", &["upgrade", "--check"], Some(77)),
                "flatpak" => (
                    "flatpak",
                    &[
                        "remote-ls",
                        "--updates",
                        "--columns=application,version,arch,description",
                    ],
                    None,
                ),
                _ => {
                    return Err(S2Error::CapabilityUnavailable {
                        namespace: "system.package.updates".into(),
                        host: "linux".into(),
                        reason: format!(
                            "Cannot measure pending updates with {}. Review the native deployment or configuration.",
                            mgr.name
                        ),
                        siblings: vec!["system.package.manager.inventory".into()],
                    });
                }
            };
            let o = run_pkg_cmd(
                program,
                args,
                C_LOCALE_ENV,
                PKG_CHECK_TIMEOUT,
                MAX_PKG_OUTPUT_BYTES,
            )
            .map_err(|error| S2Error::Adapter(format!("{program} update check failed. {error}")))?;
            if !o.success {
                if empty.is_some()
                    && o.exit_code == empty
                    && (program != "pacman" || o.stderr.is_empty())
                {
                    continue;
                }
                return Err(S2Error::Adapter(format!(
                    "Cannot measure pending updates. Check {program} {} (exit {:?}).",
                    args.join(" "),
                    o.exit_code
                )));
            }
            let text = String::from_utf8_lossy(&o.stdout);
            updates.extend(match mgr.name.as_str() {
                "apt" => parse_apt_upgradable(&text),
                "pacman" => parse_pacman_updates(&text, arch),
                "apk" => parse_apk_upgradable(&text),
                "xbps" => parse_xbps_updates(&text),
                "rpm-ostree" => parse_rpm_ostree_check(&text, arch),
                "flatpak" => parse_flatpak_updates(&text),
                _ => unreachable!(),
            });
        }

        updates.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(updates)
    }
    #[cfg(not(unix))]
    {
        Ok(Vec::new())
    }
}

// ============================================================================
// PACKAGE ACTIONS (`refresh`, `upgrade`, `install`, `remove`)
// ============================================================================

/// Pure planned execution step for a package action or whole-machine update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedCommand {
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
    pub extra_env: Vec<(String, String)>,
    pub display: String,
    pub elevation_required: bool,
    pub allow_exit_code_2: bool,
}

/// Pure plan for `system.package.{refresh,upgrade,install,remove}` across all 6 Linux ecosystems.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageActionPlan {
    pub action: String,
    pub manager: String,
    pub backend: String,
    pub packages: Vec<String>,
    pub is_declarative: bool,
    pub declarative_reason: Option<String>,
    pub command: Option<PlannedCommand>,
}

/// Builds a deterministic [`PackageActionPlan`] from detected managers and validated args.
pub fn plan_package_action(
    managers: &[PackageManagerInfo],
    has_checkupdates: bool,
    host: &str,
    action: &str,
    args: &[String],
) -> Result<PackageActionPlan, S2Error> {
    let norm = action.trim().to_ascii_lowercase();
    if !matches!(norm.as_str(), "refresh" | "upgrade" | "install" | "remove") {
        return Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.package.{norm}"),
            host: host.to_owned(),
            reason: format!(
                "unsupported package action `{action}` (supported: refresh, upgrade, install, remove)"
            ),
            siblings: vec![
                "system.package.inventory".into(),
                "system.package.updates".into(),
                "system.package.manager.inventory".into(),
            ],
        });
    }

    let mut validated_pkgs = Vec::new();
    if matches!(norm.as_str(), "install" | "remove") {
        if args.is_empty() {
            return Err(S2Error::Parse {
                message: format!("missing package name for `system.package.{norm}`"),
                hint: format!("Example: `s2 package plan {norm} ripgrep`"),
            });
        }
        for raw in args {
            let clean = validate_package_name(raw).map_err(|message| S2Error::Parse {
                message,
                hint: format!("Example: `s2 package plan {norm} ripgrep`"),
            })?;
            validated_pkgs.push(clean);
        }
    }

    let Some(primary) = managers.first() else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: format!("system.package.{norm}"),
            host: host.to_owned(),
            reason: "no supported Linux package manager detected on this host".into(),
            siblings: vec!["system.package.manager.inventory".into()],
        });
    };

    let backend = packages_backend_for(managers);

    if primary.paradigm == PackageParadigm::Declarative {
        let pkg_hint = if validated_pkgs.is_empty() {
            String::new()
        } else {
            format!(" (requested: {})", validated_pkgs.join(", "))
        };
        let reason = if primary.name == "guix" {
            format!(
                "Guix System refuses imperative `system.package.{norm}`{pkg_hint}. Review the configured channels and operating-system packages before guix system reconfigure."
            )
        } else {
            format!(
                "NixOS manages packages declaratively and refuses imperative `system.package.{norm}`{pkg_hint}; edit `/etc/nixos/configuration.nix` (or flake) and run `sudo nixos-rebuild switch`"
            )
        };
        return Ok(PackageActionPlan {
            action: norm,
            manager: primary.name.clone(),
            backend,
            packages: validated_pkgs,
            is_declarative: true,
            declarative_reason: Some(reason),
            command: None,
        });
    }

    let pkg_join = validated_pkgs.join(" ");
    let noninteractive_env = vec![
        ("DEBIAN_FRONTEND".to_owned(), "noninteractive".to_owned()),
        ("LC_ALL".to_owned(), "C".to_owned()),
    ];

    let cmd = match (primary.name.as_str(), norm.as_str()) {
        ("apt", "refresh") => PlannedCommand {
            label: "Refresh APT package lists".into(),
            program: "apt-get".into(),
            args: vec!["update".into()],
            extra_env: noninteractive_env,
            display: "apt-get update".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("apt", "upgrade") => PlannedCommand {
            label: "Upgrade APT packages".into(),
            program: "apt-get".into(),
            args: vec!["-y".into(), "upgrade".into()],
            extra_env: noninteractive_env,
            display: "DEBIAN_FRONTEND=noninteractive apt-get -y upgrade".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("apt", "install") => {
            let mut a = vec!["-y".into(), "install".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Install {pkg_join} via APT"),
                program: "apt-get".into(),
                args: a,
                extra_env: noninteractive_env,
                display: format!("DEBIAN_FRONTEND=noninteractive apt-get -y install {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("apt", "remove") => {
            let mut a = vec!["-y".into(), "remove".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Remove {pkg_join} via APT"),
                program: "apt-get".into(),
                args: a,
                extra_env: noninteractive_env,
                display: format!("DEBIAN_FRONTEND=noninteractive apt-get -y remove {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("pacman", "refresh") => {
            if has_checkupdates {
                PlannedCommand {
                    label: "Refresh pacman metadata safely via checkupdates".into(),
                    program: "checkupdates".into(),
                    args: Vec::new(),
                    extra_env: Vec::new(),
                    display: "checkupdates".into(),
                    elevation_required: false,
                    allow_exit_code_2: true,
                }
            } else {
                PlannedCommand {
                    label: "Check pacman sync database read-only (install pacman-contrib for checkupdates; avoids partial-upgrade `pacman -Sy`)".into(),
                    program: "pacman".into(),
                    args: vec!["-Qu".into()],
                    extra_env: Vec::new(),
                    display: "pacman -Qu".into(),
                    elevation_required: false,
                    allow_exit_code_2: false,
                }
            }
        }
        ("pacman", "upgrade") => PlannedCommand {
            label: "Full atomic system upgrade via pacman".into(),
            program: "pacman".into(),
            args: vec!["-Syu".into(), "--noconfirm".into()],
            extra_env: Vec::new(),
            display: "pacman -Syu --noconfirm".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("pacman", "install") => {
            let mut a = vec!["-S".into(), "--noconfirm".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Install {pkg_join} via pacman"),
                program: "pacman".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("pacman -S --noconfirm {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("pacman", "remove") => {
            let mut a = vec!["-R".into(), "--noconfirm".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Remove {pkg_join} via pacman"),
                program: "pacman".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("pacman -R --noconfirm {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("apk", "refresh") => PlannedCommand {
            label: "Refresh Alpine APK repository indexes".into(),
            program: "apk".into(),
            args: vec!["update".into()],
            extra_env: Vec::new(),
            display: "apk update".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("apk", "upgrade") => PlannedCommand {
            label: "Upgrade Alpine APK packages".into(),
            program: "apk".into(),
            args: vec!["upgrade".into()],
            extra_env: Vec::new(),
            display: "apk upgrade".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("apk", "install") => {
            let mut a = vec!["add".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Install {pkg_join} via apk"),
                program: "apk".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("apk add {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("apk", "remove") => {
            let mut a = vec!["del".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Remove {pkg_join} via apk"),
                program: "apk".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("apk del {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("xbps", "refresh") => PlannedCommand {
            label: "Synchronize Void XBPS repository metadata".into(),
            program: "xbps-install".into(),
            args: vec!["-S".into()],
            extra_env: Vec::new(),
            display: "xbps-install -S".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("xbps", "upgrade") => PlannedCommand {
            label: "Upgrade Void XBPS packages".into(),
            program: "xbps-install".into(),
            args: vec!["-Suy".into()],
            extra_env: Vec::new(),
            display: "xbps-install -Suy".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("xbps", "install") => {
            let mut a = vec!["-Sy".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Install {pkg_join} via xbps"),
                program: "xbps-install".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("xbps-install -Sy {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("xbps", "remove") => {
            let mut a = vec!["-y".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Remove {pkg_join} via xbps"),
                program: "xbps-remove".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("xbps-remove -y {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("rpm-ostree", "refresh") => PlannedCommand {
            label: "Check atomic OSTree image updates".into(),
            program: "rpm-ostree".into(),
            args: vec!["upgrade".into(), "--check".into()],
            extra_env: Vec::new(),
            display: "rpm-ostree upgrade --check".into(),
            elevation_required: false,
            allow_exit_code_2: false,
        },
        ("rpm-ostree", "upgrade") => PlannedCommand {
            label: "Stage atomic OSTree OS image upgrade".into(),
            program: "rpm-ostree".into(),
            args: vec!["upgrade".into()],
            extra_env: Vec::new(),
            display: "rpm-ostree upgrade".into(),
            elevation_required: true,
            allow_exit_code_2: false,
        },
        ("rpm-ostree", "install") => {
            let mut a = vec!["install".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Layer {pkg_join} via rpm-ostree"),
                program: "rpm-ostree".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("rpm-ostree install {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("rpm-ostree", "remove") => {
            let mut a = vec!["uninstall".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Remove layered {pkg_join} via rpm-ostree"),
                program: "rpm-ostree".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("rpm-ostree uninstall {pkg_join}"),
                elevation_required: true,
                allow_exit_code_2: false,
            }
        }
        ("flatpak", "refresh") => PlannedCommand {
            label: "Refresh Flatpak appstream metadata".into(),
            program: "flatpak".into(),
            args: vec!["update".into(), "--appstream".into(), "-y".into()],
            extra_env: Vec::new(),
            display: "flatpak update --appstream -y".into(),
            elevation_required: false,
            allow_exit_code_2: false,
        },
        ("flatpak", "upgrade") => PlannedCommand {
            label: "Upgrade Flatpak applications".into(),
            program: "flatpak".into(),
            args: vec!["update".into(), "-y".into()],
            extra_env: Vec::new(),
            display: "flatpak update -y".into(),
            elevation_required: false,
            allow_exit_code_2: false,
        },
        ("flatpak", "install") => {
            let mut a = vec!["install".into(), "-y".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Install {pkg_join} via Flatpak"),
                program: "flatpak".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("flatpak install -y {pkg_join}"),
                elevation_required: false,
                allow_exit_code_2: false,
            }
        }
        ("flatpak", "remove") => {
            let mut a = vec!["uninstall".into(), "-y".into()];
            a.extend(validated_pkgs.iter().cloned());
            PlannedCommand {
                label: format!("Uninstall {pkg_join} via Flatpak"),
                program: "flatpak".into(),
                args: a,
                extra_env: Vec::new(),
                display: format!("flatpak uninstall -y {pkg_join}"),
                elevation_required: false,
                allow_exit_code_2: false,
            }
        }
        (other, _) => {
            return Err(S2Error::CapabilityUnavailable {
                namespace: format!("system.package.{norm}"),
                host: host.to_owned(),
                reason: format!("package manager `{other}` does not support `{norm}`"),
                siblings: vec!["system.package.inventory".into()],
            });
        }
    };

    Ok(PackageActionPlan {
        action: norm,
        manager: primary.name.clone(),
        backend,
        packages: validated_pkgs,
        is_declarative: false,
        declarative_reason: None,
        command: Some(cmd),
    })
}

/// Pure/injectable execution path for `system.package.{refresh,upgrade,install,remove}`
/// (enables full unit testing of dry-run receipts, NixOS declarative boundary, and elevation guard).
pub fn execute_package_action_with_managers(
    managers: &[PackageManagerInfo],
    has_checkupdates: bool,
    host: &str,
    elevated: bool,
    action: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let plan = plan_package_action(managers, has_checkupdates, host, action, args)?;
    let ns = format!("system.package.{}", plan.action);

    if plan.is_declarative {
        let reason = plan
            .declarative_reason
            .unwrap_or_else(|| "declarative package manager refuses imperative mutations".into());
        if dry_run {
            return Ok(NamespaceReceipt {
                namespace: ns,
                verb: "run".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend: plan.backend,
                elevation_required: true,
                elapsed_ms: 0,
                previous: None,
                current: Some(json!({
                    "manager": plan.manager,
                    "paradigm": "declarative",
                    "action": plan.action,
                    "packages": plan.packages,
                })),
                message: format!("[dry-run] {reason}"),
                native_action: (plan.manager == "nix").then(|| {
                    "Edit /etc/nixos/configuration.nix && sudo nixos-rebuild switch".into()
                }),
                inspect_cmd: Some("s2 package.manager.inventory".into()),
            });
        }
        return Err(S2Error::CapabilityUnavailable {
            namespace: ns,
            host: host.to_owned(),
            reason,
            siblings: vec![
                "system.package.inventory".into(),
                "system.package.manager.inventory".into(),
            ],
        });
    }

    let cmd = plan
        .command
        .expect("non-declarative plan always has command");

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: ns,
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: plan.backend,
            elevation_required: cmd.elevation_required,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({
                "manager": plan.manager,
                "action": plan.action,
                "packages": plan.packages,
            })),
            message: format!(
                "[dry-run] Would execute `{}` on `{host}`{}.",
                cmd.display,
                if cmd.elevation_required {
                    " (requires elevation)"
                } else {
                    ""
                }
            ),
            native_action: Some(cmd.display),
            inspect_cmd: Some("s2 package.updates".into()),
        });
    }

    if cmd.elevation_required && !elevated {
        return Err(S2Error::Adapter(format!(
            "elevation required: `{ns}` (`{}`) requires root/sudo privileges on Linux",
            cmd.display
        )));
    }

    #[cfg(unix)]
    {
        let started = Instant::now();
        let arg_refs: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        let env_refs: Vec<(&str, &str)> = cmd
            .extra_env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let timeout = if plan.action == "refresh" {
            PKG_CHECK_TIMEOUT
        } else {
            PKG_ACTION_TIMEOUT
        };
        let out = run_pkg_cmd(&cmd.program, &arg_refs, &env_refs, timeout, 4 * 1024 * 1024)
            .map_err(S2Error::Adapter)?;

        let ok = out.success
            || (cmd.allow_exit_code_2 && out.exit_code == Some(2))
            || (plan.manager == "rpm-ostree"
                && plan.action == "refresh"
                && out.exit_code == Some(77))
            || (plan.manager == "pacman"
                && plan.action == "refresh"
                && cmd.program == "pacman"
                && out.exit_code == Some(1));
        if !ok {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let stdout_tail = String::from_utf8_lossy(&out.stdout)
                .lines()
                .last()
                .unwrap_or("")
                .trim()
                .to_owned();
            let detail = if !stderr.is_empty() {
                stderr
            } else {
                stdout_tail
            };
            return Err(S2Error::Adapter(format!(
                "`{}` failed (exit {:?}): {detail}",
                cmd.display, out.exit_code
            )));
        }

        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        Ok(NamespaceReceipt {
            namespace: ns,
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: plan.backend,
            elevation_required: cmd.elevation_required,
            elapsed_ms,
            previous: None,
            current: Some(json!({
                "manager": plan.manager,
                "action": plan.action,
                "packages": plan.packages,
                "exit_code": out.exit_code,
            })),
            message: format!("Executed `{}` on `{host}`.", cmd.display),
            native_action: Some(cmd.display),
            inspect_cmd: Some("s2 package.updates".into()),
        })
    }
    #[cfg(not(unix))]
    {
        Err(S2Error::CapabilityUnavailable {
            namespace: ns,
            host: host.to_owned(),
            reason: format!(
                "live Linux package execution (`{}`) is only available on Linux hosts",
                cmd.display
            ),
            siblings: vec!["system.package.inventory".into()],
        })
    }
}

/// Live entrypoint for `system.package.{refresh,upgrade,install,remove}`.
pub fn execute_package_action(
    host: &str,
    elevated: bool,
    action: &str,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let sig = probe_package_signals();
    let managers = detect_package_managers_from_signals(&sig);
    execute_package_action_with_managers(
        &managers,
        sig.has_checkupdates,
        host,
        elevated,
        action,
        args,
        dry_run,
    )
}

// ============================================================================
// WHOLE-MACHINE UPDATE STATUS (`system.update`)
// ============================================================================

/// Pure signals describing Linux auto-update timers and periodic stamps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoUpdateSignals {
    pub apt_timer_enabled: bool,
    pub apt_upgrade_stamp_ms: Option<u64>,
    pub rpm_ostree_timer_enabled: bool,
    pub rpm_ostree_last_run_ms: Option<u64>,
    pub nixos_upgrade_timer_enabled: bool,
    pub nixos_upgrade_last_run_ms: Option<u64>,
}

/// Pure resolver for auto-update enablement, schedule label, and last-run timestamp.
pub fn resolve_auto_update_status(
    managers: &[PackageManagerInfo],
    sig: &AutoUpdateSignals,
) -> (Option<bool>, Option<String>, Option<u64>) {
    match managers.first().map(|m| m.name.as_str()) {
        Some("apt") => {
            if sig.apt_timer_enabled {
                (
                    Some(true),
                    Some("apt-daily-upgrade.timer (daily)".into()),
                    sig.apt_upgrade_stamp_ms,
                )
            } else {
                (Some(false), None, sig.apt_upgrade_stamp_ms)
            }
        }
        Some("rpm-ostree") => {
            if sig.rpm_ostree_timer_enabled {
                (
                    Some(true),
                    Some("rpm-ostreed-automatic.timer".into()),
                    sig.rpm_ostree_last_run_ms,
                )
            } else {
                (Some(false), None, sig.rpm_ostree_last_run_ms)
            }
        }
        Some("nix") => {
            if sig.nixos_upgrade_timer_enabled {
                (
                    Some(true),
                    Some("nixos-upgrade.timer".into()),
                    sig.nixos_upgrade_last_run_ms,
                )
            } else {
                (Some(false), None, sig.nixos_upgrade_last_run_ms)
            }
        }
        _ => (Some(false), None, None),
    }
}

/// Builds the canonical `tracks` vector for `system.update` based on detected managers & `fwupdmgr`.
pub fn build_update_tracks(managers: &[PackageManagerInfo], has_fwupd: bool) -> Vec<String> {
    let mut tracks = Vec::new();
    match managers.first().map(|m| m.name.as_str()) {
        Some("rpm-ostree") => {
            tracks.push("ostree-image".into());
        }
        Some("nix") => {
            tracks.push("declarative-nixos".into());
        }
        Some("guix") => tracks.push("declarative-guix".into()),
        Some("flatpak") => {
            tracks.push("flatpak".into());
        }
        Some(_) => {
            tracks.push("os".into());
            tracks.push("packages".into());
        }
        None => {}
    }
    if managers.iter().any(|m| m.name == "flatpak") && !tracks.iter().any(|t| t == "flatpak") {
        tracks.push("flatpak".into());
    }
    if has_fwupd {
        tracks.push("firmware".into());
    }
    tracks
}

/// Pure assembler for [`SystemUpdateStatus`] (enables cross-platform unit testing across all distros).
// Pass independent observations to the pure assembler without probing the host.
#[allow(clippy::too_many_arguments)]
pub fn assemble_system_update_status(
    managers: &[PackageManagerInfo],
    has_fwupd: bool,
    auto_sig: &AutoUpdateSignals,
    pending_updates: &[PackageRecord],
    firmware_updates: Vec<FirmwareUpdateItem>,
    reboot_required: bool,
    reboot_reasons: &[String],
    active_job: Option<s2_spec::UpdateJobSnapshot>,
) -> SystemUpdateStatus {
    let (auto_update_enabled, auto_update_schedule, stamp_last_run) =
        resolve_auto_update_status(managers, auto_sig);
    let tracks = build_update_tracks(managers, has_fwupd);
    let pending_software_count = pending_updates.len() as u32;
    let pending_security_count = pending_updates.iter().filter(|p| p.security).count() as u32;
    let pending_firmware_count = firmware_updates.len() as u32;

    let effective_reboot =
        reboot_required || active_job.as_ref().is_some_and(|j| j.reboot_required);
    let supports_run = supports_update_run(managers);

    let last_run_at_ms = active_job
        .as_ref()
        .and_then(|j| j.finished_at_ms)
        .or(stamp_last_run);

    let last_outcome = if let Some(ref job) = active_job {
        if job.finished_at_ms.is_none() {
            "in_progress".into()
        } else if let Some(failure) = job.failure_outcome() {
            failure.into()
        } else {
            "ok".into()
        }
    } else if stamp_last_run.is_some() {
        "ok".into()
    } else {
        "unknown".into()
    };

    let state = if let Some(failure) = active_job.as_ref().and_then(|job| job.failure_outcome()) {
        failure.into()
    } else if let Some(ref job) = active_job
        && job.finished_at_ms.is_none()
    {
        job.state.clone()
    } else if effective_reboot {
        "reboot_required".into()
    } else if pending_software_count > 0 || pending_firmware_count > 0 {
        "updates_available".into()
    } else {
        "idle".into()
    };

    let detail = if managers
        .first()
        .is_some_and(|m| m.paradigm == PackageParadigm::Declarative)
    {
        managers.first().and_then(|m| m.detail.clone())
    } else if let Some(first_reason) = reboot_reasons.first() {
        Some(first_reason.clone())
    } else {
        managers.first().and_then(|m| m.detail.clone())
    };

    SystemUpdateStatus {
        auto_update_enabled,
        auto_update_schedule,
        state,
        last_run_at_ms,
        last_outcome,
        tracks,
        pending_software_count: Some(pending_software_count),
        pending_security_count: Some(pending_security_count),
        pending_firmware_count: has_fwupd.then_some(pending_firmware_count),
        firmware_updates,
        reboot_required: effective_reboot,
        supports_run,
        detail,
        active_job,
    }
}

#[cfg(unix)]
fn file_mtime_epoch_ms(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_millis() as u64)
}

#[cfg(unix)]
fn probe_systemd_timer(unit: &str) -> (bool, Option<u64>) {
    let wants_path = Path::new("/etc/systemd/system/timers.target.wants").join(unit);
    let enabled = if command_in_path("systemctl") {
        run_pkg_cmd(
            "systemctl",
            &["is-enabled", unit],
            C_LOCALE_ENV,
            TIMER_PROBE_TIMEOUT,
            4096,
        )
        .ok()
        .is_some_and(|o| {
            let text = String::from_utf8_lossy(&o.stdout)
                .trim()
                .to_ascii_lowercase();
            o.success || text == "enabled" || text == "enabled-runtime"
        })
    } else {
        wants_path.exists()
    };

    let last_run = if command_in_path("systemctl") {
        run_pkg_cmd(
            "systemctl",
            &["show", "-p", "LastTriggerUSec", "--value", unit],
            C_LOCALE_ENV,
            TIMER_PROBE_TIMEOUT,
            4096,
        )
        .ok()
        .filter(|o| o.success)
        .and_then(|o| {
            crate::session::parse_systemd_timestamp_ms(&String::from_utf8_lossy(&o.stdout))
        })
    } else {
        None
    };

    (enabled, last_run)
}

fn probe_auto_update_signals(
    init: InitSystem,
    managers: &[PackageManagerInfo],
) -> AutoUpdateSignals {
    #[cfg(unix)]
    {
        let mut sig = AutoUpdateSignals::default();
        let primary = managers.first().map(|m| m.name.as_str());
        match primary {
            Some("apt") => {
                if init == InitSystem::Systemd {
                    let (en, _) = probe_systemd_timer("apt-daily-upgrade.timer");
                    sig.apt_timer_enabled = en;
                }
                sig.apt_upgrade_stamp_ms =
                    file_mtime_epoch_ms(Path::new("/var/lib/apt/periodic/upgrade-stamp"));
            }
            Some("rpm-ostree") if init == InitSystem::Systemd => {
                let (en, last) = probe_systemd_timer("rpm-ostreed-automatic.timer");
                sig.rpm_ostree_timer_enabled = en;
                sig.rpm_ostree_last_run_ms = last;
            }
            Some("nix") if init == InitSystem::Systemd => {
                let (en, last) = probe_systemd_timer("nixos-upgrade.timer");
                sig.nixos_upgrade_timer_enabled = en;
                sig.nixos_upgrade_last_run_ms = last;
            }
            _ => {}
        }
        sig
    }
    #[cfg(not(unix))]
    {
        let _ = (init, managers);
        AutoUpdateSignals::default()
    }
}

fn live_reboot_required() -> (bool, Vec<String>) {
    detect_reboot_required_from(
        Path::new("/run/reboot-required"),
        Path::new("/var/run/reboot-required"),
        Path::new("/run/reboot-required.pkgs"),
        Path::new("/var/run/reboot-required.pkgs"),
        Path::new("/ostree/deploy"),
        Path::new("/proc/cmdline"),
        Path::new("/boot/loader/entries"),
        Path::new("/proc/sys/kernel/osrelease"),
        Path::new("/lib/modules"),
    )
}

/// Reads live whole-machine update status (`system.update`), merging auto-update timers,
/// pending software/security/firmware counts, reboot status, and active [`UpdateJobManager`] state.
pub fn read_system_update_status(
    init: InitSystem,
    job_mgr: &UpdateJobManager,
) -> SystemUpdateStatus {
    let sig = probe_package_signals();
    let managers = detect_package_managers_from_signals(&sig);
    let auto_sig = probe_auto_update_signals(init, &managers);
    let pending = list_package_updates();
    let firmware = probe_firmware_updates();
    let (reboot_required, reboot_reasons) = live_reboot_required();
    let active_job = job_mgr.snapshot();

    let firmware_failed = sig.has_fwupdmgr && firmware.is_none();
    let mut status = assemble_system_update_status(
        &managers,
        sig.has_fwupdmgr,
        &auto_sig,
        pending.as_deref().unwrap_or_default(),
        firmware.unwrap_or_default(),
        reboot_required,
        &reboot_reasons,
        active_job,
    );
    let mut errors = Vec::new();
    if let Err(error) = pending {
        status.pending_software_count = None;
        status.pending_security_count = None;
        errors.push(format!("Software count unknown. {error}"));
    }
    if firmware_failed {
        status.pending_firmware_count = None;
        errors.push("Firmware count unknown. fwupdmgr probe failed.".into());
    }
    if !errors.is_empty() {
        if status.state == "idle" {
            status.state = "unknown".into();
        }
        status.detail = Some(errors.join(" "));
    }
    status
}

// ============================================================================
// SYSTEM.UPDATE.CHECK (READ-ONLY) & SYSTEM.UPDATE.RUN (ASYNC ORCHESTRATION)
// ============================================================================

/// Pure list of read-only check command display strings for `update plan check`.
pub fn plan_system_update_check_commands(
    managers: &[PackageManagerInfo],
    has_checkupdates: bool,
    has_fwupd: bool,
) -> Vec<String> {
    let mut cmds = Vec::new();
    for mgr in managers {
        match mgr.name.as_str() {
            "apt" => cmds.push("apt list --upgradable".into()),
            "pacman" => {
                if has_checkupdates {
                    cmds.push("checkupdates".into());
                } else {
                    cmds.push("pacman -Qu".into());
                }
            }
            "apk" => cmds.push("apk list --upgradable".into()),
            "xbps" => cmds.push("xbps-install -Mun".into()),
            "rpm-ostree" => cmds.push("rpm-ostree upgrade --check".into()),
            "flatpak" => cmds.push(
                "flatpak remote-ls --updates --columns=application,version,arch,description".into(),
            ),
            "nix" => {}
            _ => {}
        }
    }
    if has_fwupd {
        cmds.push("fwupdmgr get-updates --json".into());
    }
    cmds
}

/// Executes or dry-run plans a read-only whole-machine update check (`system.update.check`).
pub fn execute_system_update_check(dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let sig = probe_package_signals();
    let managers = detect_package_managers_from_signals(&sig);
    let backend = update_backend_for(&managers, sig.has_fwupdmgr);
    let check_cmds =
        plan_system_update_check_commands(&managers, sig.has_checkupdates, sig.has_fwupdmgr);
    let native_action = if check_cmds.is_empty() {
        "none (declarative or no checkable feeds)".to_owned()
    } else {
        check_cmds.join(" && ")
    };

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.update.check".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend,
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({ "commands": check_cmds })),
            message: format!("[dry-run] Would run read-only update checks: `{native_action}`."),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get update".into()),
        });
    }

    #[cfg(unix)]
    let started = Instant::now();

    let pending = list_package_updates()?;
    let firmware = probe_firmware_updates();
    let sw_count = pending.len() as u32;
    let sec_count = pending.iter().filter(|p| p.security).count() as u32;
    if sig.has_fwupdmgr && firmware.is_none() {
        return Err(S2Error::Adapter(
            "Firmware count unknown. fwupdmgr probe failed.".into(),
        ));
    }
    let fw_count = firmware.as_ref().map(Vec::len);

    #[cfg(unix)]
    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    #[cfg(not(unix))]
    let elapsed_ms = 0u64;

    Ok(NamespaceReceipt {
        namespace: "system.update.check".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend,
        elevation_required: false,
        elapsed_ms,
        previous: None,
        current: Some(json!({
            "pending_software_count": sw_count,
            "pending_security_count": sec_count,
            "pending_firmware_count": fw_count,
            "firmware_updates": firmware,
        })),
        message: format!(
            "{sw_count} software updates ({sec_count} security). {}",
            fw_count.map_or_else(
                || "Firmware feed unavailable.".to_string(),
                |n| format!("{n} firmware updates.")
            )
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get update".into()),
    })
}

/// Pure planner for `system.update.install` step sequences across all Linux ecosystems and scopes.
pub fn plan_system_update_steps(
    managers: &[PackageManagerInfo],
    has_fwupd: bool,
    has_python_apt: bool,
    host: &str,
    scope: UpdateScope,
) -> Result<Vec<PlannedCommand>, S2Error> {
    let primary = managers.first();
    if primary.is_some_and(|m| m.paradigm == PackageParadigm::Declarative) {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.install".into(),
            host: host.to_owned(),
            reason: primary
                .and_then(|m| m.detail.clone())
                .unwrap_or_else(|| "Declarative host. No imperative update is planned.".into()),
            siblings: vec!["system.update.check".into()],
        });
    }
    if scope == UpdateScope::Security {
        if !primary.is_some_and(|p| p.name == "apt") || !has_python_apt {
            return Err(S2Error::CapabilityUnavailable {
                namespace: "system.update.install".into(), host: host.into(),
                reason: "No supported native security-only selector. APT requires the system python3-apt binding and trusted security indexes.".into(),
                siblings: vec!["system.update.check".into()],
            });
        }
        return Ok(vec![PlannedCommand {
            label:"APT security updates".into(),
            program:"/usr/bin/python3".into(),
            args:vec!["-I".into(),"-c".into(),include_str!("packages/apt_security.py").into(),"preview".into()],
            extra_env:vec![("DEBIAN_FRONTEND".into(),"noninteractive".into()),("LC_ALL".into(),"C".into())],
            display:"APT: upgrade only installed candidates from trusted Debian or Ubuntu security indexes".into(),
            elevation_required:true,allow_exit_code_2:false,
        }]);
    }
    let wants_software = matches!(scope, UpdateScope::All | UpdateScope::Software);
    let wants_firmware = matches!(scope, UpdateScope::All | UpdateScope::Firmware);

    let mut steps = Vec::new();
    let noninteractive_env = vec![
        ("DEBIAN_FRONTEND".to_owned(), "noninteractive".to_owned()),
        ("LC_ALL".to_owned(), "C".to_owned()),
    ];

    if wants_software {
        let Some(p) = primary else {
            return Err(S2Error::CapabilityUnavailable {
                namespace: "system.update.install".into(),
                host: host.to_owned(),
                reason: "no supported Linux package manager detected for software updates".into(),
                siblings: vec![
                    "system.update".into(),
                    "system.package.manager.inventory".into(),
                ],
            });
        };
        match p.name.as_str() {
            "apt" => {
                steps.push(PlannedCommand {
                    label: "Refreshing APT repositories".into(),
                    program: "apt-get".into(),
                    args: vec!["update".into()],
                    extra_env: noninteractive_env.clone(),
                    display: "apt-get update".into(),
                    elevation_required: true,
                    allow_exit_code_2: false,
                });
                steps.push(PlannedCommand {
                    label: "Upgrading APT packages".into(),
                    program: "apt-get".into(),
                    args: vec!["-y".into(), "upgrade".into()],
                    extra_env: noninteractive_env,
                    display: "DEBIAN_FRONTEND=noninteractive apt-get -y upgrade".into(),
                    elevation_required: true,
                    allow_exit_code_2: false,
                });
            }
            "pacman" => {
                steps.push(PlannedCommand {
                    label: "Upgrading system via pacman".into(),
                    program: "pacman".into(),
                    args: vec!["-Syu".into(), "--noconfirm".into()],
                    extra_env: Vec::new(),
                    display: "pacman -Syu --noconfirm".into(),
                    elevation_required: true,
                    allow_exit_code_2: false,
                });
            }
            "apk" => {
                steps.push(PlannedCommand {
                    label: "Refreshing Alpine APK indexes".into(),
                    program: "apk".into(),
                    args: vec!["update".into()],
                    extra_env: Vec::new(),
                    display: "apk update".into(),
                    elevation_required: true,
                    allow_exit_code_2: false,
                });
                steps.push(PlannedCommand {
                    label: "Upgrading Alpine APK packages".into(),
                    program: "apk".into(),
                    args: vec!["upgrade".into()],
                    extra_env: Vec::new(),
                    display: "apk upgrade".into(),
                    elevation_required: true,
                    allow_exit_code_2: false,
                });
            }
            "xbps" => {
                steps.push(PlannedCommand {
                    label: "Upgrading Void XBPS packages".into(),
                    program: "xbps-install".into(),
                    args: vec!["-Suy".into()],
                    extra_env: Vec::new(),
                    display: "xbps-install -Suy".into(),
                    elevation_required: true,
                    allow_exit_code_2: false,
                });
            }
            "rpm-ostree" => {
                steps.push(PlannedCommand {
                    label: "Staging atomic OSTree OS upgrade".into(),
                    program: "rpm-ostree".into(),
                    args: vec!["upgrade".into()],
                    extra_env: Vec::new(),
                    display: "rpm-ostree upgrade".into(),
                    elevation_required: true,
                    allow_exit_code_2: false,
                });
            }
            "flatpak" => {
                steps.push(PlannedCommand {
                    label: "Upgrading Flatpak applications".into(),
                    program: "flatpak".into(),
                    args: vec!["update".into(), "-y".into()],
                    extra_env: Vec::new(),
                    display: "flatpak update -y".into(),
                    elevation_required: false,
                    allow_exit_code_2: false,
                });
            }
            other => {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: "system.update.install".into(),
                    host: host.to_owned(),
                    reason: format!(
                        "package manager `{other}` does not support `system.update.install`"
                    ),
                    siblings: vec!["system.update".into()],
                });
            }
        }

        // Upgrade secondary Flatpak apps alongside OS manager on `all` or `software` scope.
        if matches!(scope, UpdateScope::All | UpdateScope::Software)
            && p.name != "flatpak"
            && managers.iter().any(|m| m.name == "flatpak")
        {
            steps.push(PlannedCommand {
                label: "Upgrading Flatpak applications".into(),
                program: "flatpak".into(),
                args: vec!["update".into(), "-y".into()],
                extra_env: Vec::new(),
                display: "flatpak update -y".into(),
                elevation_required: false,
                allow_exit_code_2: false,
            });
        }
    }

    if wants_firmware {
        if has_fwupd {
            steps.push(PlannedCommand {
                label: "Applying firmware updates via fwupdmgr".into(),
                program: "fwupdmgr".into(),
                args: vec!["update".into(), "-y".into(), "--no-reboot-check".into()],
                extra_env: Vec::new(),
                display: "fwupdmgr update -y --no-reboot-check".into(),
                elevation_required: true,
                allow_exit_code_2: true,
            });
        } else if scope == UpdateScope::Firmware {
            return Err(S2Error::CapabilityUnavailable {
                namespace: "system.update.install".into(),
                host: host.to_owned(),
                reason: "firmware update scope requires `fwupdmgr` (fwupd), which is not installed on this host".into(),
                siblings: vec!["system.update".into()],
            });
        }
    }

    if steps.is_empty() {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.install".into(),
            host: host.to_owned(),
            reason: format!(
                "no executable update steps available for scope `{}`",
                scope.as_str()
            ),
            siblings: vec!["system.update".into()],
        });
    }

    Ok(steps)
}

/// Pure/injectable implementation of `system.update.install` supporting dry-run plans, NixOS
/// declarative boundaries, upfront elevation checks, and single-flight async execution.
// Inject detected managers separately so tests can exercise the live execution plan.
#[allow(clippy::too_many_arguments)]
pub fn execute_system_update_run_with_managers(
    init: InitSystem,
    managers: &[PackageManagerInfo],
    has_fwupd: bool,
    has_python_apt: bool,
    host: &str,
    elevated: bool,
    job_mgr: &UpdateJobManager,
    power_scheduler: &Arc<PowerActionScheduler>,
    scope: UpdateScope,
    auto_reboot: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let backend = update_backend_for(managers, has_fwupd);
    #[cfg(unix)]
    if dry_run
        && !auto_reboot
        && scope == UpdateScope::Security
        && let Some(review) = security::review(init, managers, host)
    {
        return review;
    }
    let steps = plan_system_update_steps(managers, has_fwupd, has_python_apt, host, scope)?;
    #[cfg(unix)]
    let steps = if scope == UpdateScope::Security {
        let mut checked = steps;
        let step = &mut checked[0];
        let args: Vec<_> = step.args.iter().map(String::as_str).collect();
        let output = run_pkg_cmd(
            &step.program,
            &args,
            &[("LC_ALL", "C")],
            Duration::from_secs(45),
            4096,
        )
        .map_err(S2Error::Adapter)?;
        let text = String::from_utf8_lossy(&output.stdout);
        let proof = text.trim().split_once(' ').and_then(|(n, token)| {
            (output.success && token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()))
                .then_some((n.parse::<usize>().ok()?, token))
        });
        let Some((count, token)) = proof else {
            return Err(S2Error::CapabilityUnavailable{namespace:"system.update.install".into(), host:host.into(),
                reason:"APT could not verify a closed security-only upgrade. Check trusted security indexes, holds and dependencies.".into(),
                siblings:vec!["system.update.check".into()]});
        };
        step.display
            .push_str(&format!(" ({count} selected from local indexes)"));
        step.args[3] = token.into();
        if !dry_run && count == 0 {
            return Ok(NamespaceReceipt {
                namespace: "system.update.install".into(),
                verb: "run".into(),
                dry_run: false,
                outcome: "no_op".into(),
                backend,
                elevation_required: false,
                elapsed_ms: 0,
                previous: None,
                current: Some(json!({"scope":"security","selected":0})),
                message: "No eligible security upgrades in the local APT indexes.".into(),
                native_action: None,
                inspect_cmd: Some("s2 get update".into()),
            });
        }
        checked
    } else {
        steps
    };
    let elevation_required = steps.iter().any(|s| s.elevation_required) || auto_reboot;
    let reboot = native_power_command(init, "reboot").filter(|_| auto_reboot);
    if auto_reboot && reboot.is_none() {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.install".into(),
            host: host.into(),
            reason: "No reboot command is available for this init system".into(),
            siblings: vec!["system.update.check".into()],
        });
    }
    let plan = UpdatePlan {
        scope,
        backend,
        elevation_required,
        reboot: reboot.map(|(_, _, action)| format!("{action} (delay=5s)")),
        steps: steps
            .into_iter()
            .map(|step| UpdateStep {
                track: match step.program.as_str() {
                    "fwupdmgr" => "firmware",
                    "flatpak" => "flatpak",
                    "rpm-ostree" => "os",
                    _ => "packages",
                },
                display: step.display.clone(),
                command: step,
                proof: UpdateProof::Completed,
            })
            .collect(),
    };
    if dry_run {
        return Ok(plan.preview(job_mgr));
    }

    if elevation_required && !elevated {
        return Err(S2Error::Adapter(format!(
            "elevation required: `system.update.install` (scope={}) requires root/sudo privileges on Linux",
            scope.as_str()
        )));
    }

    #[cfg(unix)]
    {
        let power_sched = Arc::clone(power_scheduler);
        Ok(plan.run(
            job_mgr,
            |step, handle| {
                let args: Vec<_> = step.args.iter().map(String::as_str).collect();
                let env: Vec<_> = step
                    .extra_env
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let code =
                    run_pkg_cmd_streaming(&step.program, &args, &env, UPDATE_STEP_TIMEOUT, handle)
                        .map_err(|e| e.to_string())?;
                if code == Some(0) || (step.allow_exit_code_2 && code == Some(2)) {
                    Ok(())
                } else {
                    Err(format!("exit code {code:?}"))
                }
            },
            || live_reboot_required().0,
            move || {
                let (prog, args, action) = reboot.ok_or("No reboot command")?;
                power_sched
                    .schedule_and_wait("reboot", 5, action, move || {
                        let result = Command::new(prog)
                            .args(args)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                        if result.is_ok_and(|s| s.success()) {
                            Ok(())
                        } else {
                            Err(S2Error::Adapter("Reboot request failed".into()))
                        }
                    })
                    .map_err(|e| e.to_string())
            },
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = (job_mgr, power_scheduler);
        let native_action = plan.native_action();
        Err(S2Error::CapabilityUnavailable {
            namespace: "system.update.install".into(),
            host: host.to_owned(),
            reason: format!(
                "live Linux system update execution (`{native_action}`) is only available on Linux hosts"
            ),
            siblings: vec!["system.update".into()],
        })
    }
}

/// Live entrypoint for `system.update.install`.
// Keep the scheduler and job manager separate from the public update options.
#[allow(clippy::too_many_arguments)]
pub fn execute_system_update_run(
    init: InitSystem,
    host: &str,
    elevated: bool,
    job_mgr: &UpdateJobManager,
    power_scheduler: &Arc<PowerActionScheduler>,
    scope: UpdateScope,
    auto_reboot: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let sig = probe_package_signals();
    let managers = detect_package_managers_from_signals(&sig);
    execute_system_update_run_with_managers(
        init,
        &managers,
        sig.has_fwupdmgr,
        sig.has_python_apt,
        host,
        elevated,
        job_mgr,
        power_scheduler,
        scope,
        auto_reboot,
        dry_run,
    )
}

// ============================================================================
// BOUNDED & STREAMING SUBPROCESS HELPERS (UNIX ONLY)
// ============================================================================

#[cfg(unix)]
struct PkgCmdOutput {
    success: bool,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

#[cfg(unix)]
fn run_pkg_cmd(
    program: &str,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<PkgCmdOutput, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).envs(extra_env.iter().copied());
    let out = s2_engine::finite::unix_capture(
        cmd,
        s2_engine::finite::Limits {
            timeout,
            stdout: max_stdout_bytes,
            stderr: 128 * 1024,
        },
        |_, _| {},
    )
    .map_err(|e| format!("{program} failed ({e})"))?;
    Ok(PkgCmdOutput {
        success: out.status.success(),
        exit_code: out.status.code(),
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

#[cfg(unix)]
fn run_pkg_cmd_streaming(
    program: &str,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
    handle: &s2_engine::UpdateJobHandle,
) -> Result<Option<i32>, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).envs(extra_env.iter().copied());
    handle
        .run_command(cmd, timeout)
        .map(|(exit, _)| exit.code())
}

// ============================================================================
// PLATFORM-INDEPENDENT UNIT TESTS (RUN ON WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guix_profile_and_plans_stay_declarative() {
        let guix = detect_package_managers_from_signals(&PackageProbeSignals {
            is_guix_system: true,
            has_flatpak: true,
            ..Default::default()
        });
        assert_eq!(guix[0].name, "guix");
        let rows = parse_guix_profile(
            "tool  \t1.0 \tout\t/gnu/store/test\ntool\t1.0\tdoc\t/gnu/store/docs",
            "x86_64",
        )
        .unwrap();
        assert_eq!(rows[0].name, "tool");
        assert_ne!(rows[0].id, rows[1].id);
        assert!(parse_guix_profile("truncated", "x86_64").is_err());
        for verb in ["refresh", "upgrade"] {
            let call = |dry| {
                execute_package_action_with_managers(&guix, false, "host", true, verb, &[], dry)
            };
            let plan = call(true).unwrap();
            assert!(plan.message.contains("Guix System") && plan.native_action.is_none());
            assert!(matches!(
                call(false),
                Err(S2Error::CapabilityUnavailable { .. })
            ));
        }
    }

    #[test]
    fn detect_package_managers_covers_all_six_ecosystems_plus_flatpak() {
        // 1. Bluefin / Silverblue (rpm-ostree + flatpak)
        let bluefin = detect_package_managers_from_signals(&PackageProbeSignals {
            has_rpm_ostree: true,
            has_flatpak: true,
            has_fwupdmgr: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(bluefin.len(), 2);
        assert_eq!(bluefin[0].name, "rpm-ostree");
        assert_eq!(bluefin[0].paradigm, PackageParadigm::ImageAtomic);
        assert!(bluefin[0].supports_upgrade);
        assert!(bluefin[0].supports_install_remove);
        assert_eq!(bluefin[1].name, "flatpak");
        assert_eq!(bluefin[1].paradigm, PackageParadigm::Imperative);
        assert_eq!(packages_backend_for(&bluefin), "linux/rpm-ostree+flatpak");
        assert_eq!(
            update_backend_for(&bluefin, true),
            "linux/rpm-ostree+flatpak+fwupd"
        );
        assert!(supports_update_run(&bluefin));

        // 2. NixOS (declarative)
        let nixos = detect_package_managers_from_signals(&PackageProbeSignals {
            is_nixos: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(nixos.len(), 1);
        assert_eq!(nixos[0].name, "nix");
        assert_eq!(nixos[0].paradigm, PackageParadigm::Declarative);
        assert!(nixos[0].supports_query);
        assert!(!nixos[0].supports_updates_check);
        assert!(!nixos[0].supports_upgrade);
        assert!(!nixos[0].supports_install_remove);
        assert!(
            nixos[0]
                .detail
                .as_deref()
                .unwrap_or("")
                .contains("/etc/nixos/configuration.nix")
        );
        assert_eq!(primary_mutation_support(&nixos), (false, false));
        assert!(!supports_update_run(&nixos));

        // 3. Ubuntu / Pop!_OS (apt)
        let apt = detect_package_managers_from_signals(&PackageProbeSignals {
            has_apt: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(apt[0].name, "apt");
        assert_eq!(apt[0].paradigm, PackageParadigm::Imperative);

        // 4. Arch / CachyOS (pacman)
        let pacman = detect_package_managers_from_signals(&PackageProbeSignals {
            has_pacman: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(pacman[0].name, "pacman");
        assert_eq!(pacman[0].paradigm, PackageParadigm::Imperative);

        // 5. Alpine (apk)
        let apk = detect_package_managers_from_signals(&PackageProbeSignals {
            has_apk: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(apk[0].name, "apk");
        assert_eq!(apk[0].paradigm, PackageParadigm::Imperative);

        // 6. Void (xbps)
        let xbps = detect_package_managers_from_signals(&PackageProbeSignals {
            has_xbps: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(xbps[0].name, "xbps");
        assert_eq!(xbps[0].paradigm, PackageParadigm::Imperative);
    }

    #[test]
    fn parse_apt_installed_and_upgradable_with_security_detection() {
        let dpkg_out = "\
openssl\t3.0.13-0ubuntu3.4\tamd64\tSecure Sockets Layer toolkit - cryptographic utility\n\
ripgrep\t14.1.0-1\tamd64\tRecursively searches directories for a regex pattern\n\
libssl3t64\t3.0.13-0ubuntu3.4\tamd64\tSecure Sockets Layer toolkit - shared libraries\n";
        let manual: BTreeSet<String> = ["ripgrep".into(), "openssl".into()].into_iter().collect();
        let installed = parse_dpkg_query_installed(dpkg_out, Some(&manual));
        assert_eq!(installed.len(), 3);
        assert_eq!(installed[0].id, "apt:openssl");
        assert_eq!(installed[0].origin, "explicit");
        assert_eq!(installed[0].arch, "amd64");
        assert_eq!(installed[2].id, "apt:libssl3t64");
        assert_eq!(installed[2].origin, "dependency");

        let upgradable = "\
WARNING: apt does not have a stable CLI interface.\n\
Listing...\n\
openssl/noble-updates,noble-security 3.0.13-0ubuntu3.5 amd64 [upgradable from: 3.0.13-0ubuntu3.4]\n\
curl/noble-updates 8.5.0-2ubuntu10.6 amd64 [upgradable from: 8.5.0-2ubuntu10.5]\n";
        let updates = parse_apt_upgradable(upgradable);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].name, "openssl");
        assert_eq!(updates[0].version, "3.0.13-0ubuntu3.4");
        assert_eq!(
            updates[0].available_version.as_deref(),
            Some("3.0.13-0ubuntu3.5")
        );
        assert!(updates[0].update_available);
        assert!(updates[0].security);

        assert_eq!(updates[1].name, "curl");
        assert!(!updates[1].security);
    }

    #[test]
    fn parse_pacman_installed_explicit_vs_dep_and_readonly_updates() {
        let all = "linux-cachyos 6.12.5-1\nopenssl 3.4.0-1\nglibc 2.40+r16-1\n";
        let explicit = "linux-cachyos 6.12.5-1\n";
        let installed = parse_pacman_installed(all, Some(explicit), "x86_64");
        assert_eq!(installed.len(), 3);
        assert_eq!(installed[0].id, "pacman:linux-cachyos");
        assert_eq!(installed[0].origin, "explicit");
        assert_eq!(installed[1].origin, "dependency");

        let check_out = "\
linux-cachyos 6.12.5-1 -> 6.12.8-1\n\
openssl 3.4.0-1 -> 3.4.0-2\n\
nvidia-utils 565.57.01-1 -> 565.77-1 [ignored]\n";
        let updates = parse_pacman_updates(check_out, "x86_64");
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].name, "linux-cachyos");
        assert_eq!(updates[0].version, "6.12.5-1");
        assert_eq!(updates[0].available_version.as_deref(), Some("6.12.8-1"));
        assert_eq!(updates[1].name, "openssl");
    }

    #[test]
    fn parse_apk_installed_and_upgradable() {
        let installed_out = "\
busybox-1.36.1-r29 x86_64 {busybox} (GPL-2.0-only) [installed]\n\
alpine-baselayout-data-3.6.5-r0 x86_64 {alpine-baselayout} (GPL-2.0-only) [installed]\n\
g++-13.2.1_git20240309-r0 x86_64 {gcc} (GPL-2.0-or-later) [installed]\n";
        let installed = parse_apk_installed(installed_out);
        assert_eq!(installed.len(), 3);
        assert_eq!(installed[0].name, "busybox");
        assert_eq!(installed[0].version, "1.36.1-r29");
        assert_eq!(installed[0].arch, "x86_64");
        assert_eq!(installed[1].name, "alpine-baselayout-data");
        assert_eq!(installed[1].version, "3.6.5-r0");
        assert_eq!(installed[2].name, "g++");
        assert_eq!(installed[2].version, "13.2.1_git20240309-r0");

        let upgradable_out = "\
openssl-3.3.2-r1 x86_64 {openssl} (Apache-2.0) [upgradable from: openssl-3.3.2-r0]\n";
        let updates = parse_apk_upgradable(upgradable_out);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].id, "apk:openssl");
        assert_eq!(updates[0].version, "3.3.2-r0");
        assert_eq!(updates[0].available_version.as_deref(), Some("3.3.2-r1"));
        assert!(updates[0].update_available);
    }

    #[test]
    fn parse_xbps_installed_and_dry_run_updates() {
        let installed_out = "\
ii base-files-0.144_2             Void Linux base system files\n\
ii ripgrep-14.1.1_1               Fast line-oriented search tool\n";
        let manual_out = "ripgrep-14.1.1_1\n";
        let installed = parse_xbps_installed(installed_out, Some(manual_out), "x86_64");
        assert_eq!(installed.len(), 2);
        assert_eq!(installed[0].name, "base-files");
        assert_eq!(installed[0].version, "0.144_2");
        assert_eq!(installed[0].origin, "dependency");
        assert_eq!(installed[1].name, "ripgrep");
        assert_eq!(installed[1].origin, "explicit");
        assert_eq!(installed[1].summary, "Fast line-oriented search tool");

        let mun_out = "\
openssl-3.3.2_1 update x86_64 https://repo-default.voidlinux.org/current 4123456 1234567\n\
curl-8.10.1_1 update x86_64 https://repo-default.voidlinux.org/current 512345 123456\n";
        let updates = parse_xbps_updates(mun_out);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].id, "xbps:openssl");
        assert_eq!(updates[0].available_version.as_deref(), Some("3.3.2_1"));
        assert_eq!(updates[0].arch, "x86_64");
    }

    #[test]
    fn parse_rpm_ostree_and_flatpak_installed_and_updates() {
        let rpm_out = "kernel\t6.11.4-301.fc41\tx86_64\tThe Linux kernel\n";
        let rpm_pkgs = parse_rpm_installed(rpm_out, "rpm-ostree", "image");
        assert_eq!(rpm_pkgs.len(), 1);
        assert_eq!(rpm_pkgs[0].id, "rpm-ostree:kernel");
        assert_eq!(rpm_pkgs[0].origin, "image");

        let ostree_none = "No upgrade available.\n";
        assert!(parse_rpm_ostree_check(ostree_none, "x86_64").is_empty());

        let ostree_img = "\
AvailableUpdate:\n\
        Version: 41.20260420.0 (2026-04-20T05:12:00Z)\n\
         Commit: 9a8b7c6d5e4f\n\
  SecAdvisories: 2 important, 1 moderate\n\
           Diff: 14 upgraded, 1 added\n";
        let img_updates = parse_rpm_ostree_check(ostree_img, "x86_64");
        assert_eq!(img_updates.len(), 1);
        assert_eq!(img_updates[0].id, "rpm-ostree:os-image");
        assert_eq!(
            img_updates[0].available_version.as_deref(),
            Some("41.20260420.0")
        );
        assert!(img_updates[0].security);
        assert!(img_updates[0].summary.contains("14 upgraded, 1 added"));

        let flatpak_inst = "\
Application ID\tVersion\tArch\tDescription\n\
org.mozilla.firefox\t133.0.3\tx86_64\tFast, Private & Safe Web Browser\n";
        let fp_pkgs = parse_flatpak_installed(flatpak_inst);
        assert_eq!(fp_pkgs.len(), 1);
        assert_eq!(fp_pkgs[0].id, "flatpak:org.mozilla.firefox");
        assert_eq!(fp_pkgs[0].origin, "explicit");

        let flatpak_upd = "org.mozilla.firefox\t134.0\tx86_64\tFast, Private & Safe Web Browser\n";
        let fp_updates = parse_flatpak_updates(flatpak_upd);
        assert_eq!(fp_updates.len(), 1);
        assert_eq!(fp_updates[0].available_version.as_deref(), Some("134.0"));
        assert!(fp_updates[0].update_available);
    }

    #[test]
    fn parse_nix_store_references_strips_hash_and_marks_declarative() {
        let nix_out = "\
/nix/store/0123456789abcdefghijklmnopqrstuv-bash-interactive-5.2p37\n\
/nix/store/abcdef01234567890123456789abcdef-ripgrep-14.1.1\n\
/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-glibc-2.40-36\n\
/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-nixos-help\n";
        let pkgs = parse_nix_store_references(nix_out, "x86_64");
        assert_eq!(pkgs.len(), 4);
        assert_eq!(pkgs[0].id, "nix:bash-interactive");
        assert_eq!(pkgs[0].version, "5.2p37");
        assert_eq!(pkgs[0].origin, "declarative");
        assert_eq!(pkgs[1].name, "ripgrep");
        assert_eq!(pkgs[1].version, "14.1.1");
        assert_eq!(pkgs[2].name, "glibc");
        assert_eq!(pkgs[2].version, "2.40-36");
        assert_eq!(pkgs[3].name, "nixos-help");
        assert_eq!(pkgs[3].version, "declarative");
    }

    #[test]
    fn parse_fwupdmgr_updates_json_extracts_capsule_releases() {
        let payload = r#"{
            "Devices": [
                {
                    "Name": "System Firmware",
                    "Version": "1.12.0",
                    "Releases": [
                        {
                            "Version": "1.14.0",
                            "Summary": "UEFI capsule security update"
                        }
                    ]
                },
                {
                    "Name": "WD_BLACK SN850X NVMe",
                    "Version": "620361WD",
                    "Releases": [
                        {
                            "Version": "624361WD",
                            "Description": "<p>Improves <b>power</b> stability.</p>"
                        }
                    ]
                }
            ]
        }"#;
        let items = parse_fwupdmgr_updates_json(payload).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].device, "System Firmware");
        assert_eq!(items[0].current_version, "1.12.0");
        assert_eq!(items[0].available_version, "1.14.0");
        assert_eq!(items[0].summary, "UEFI capsule security update");
        assert_eq!(items[1].device, "WD_BLACK SN850X NVMe");
        assert_eq!(items[1].summary, "Improves power stability.");

        assert!(parse_fwupdmgr_updates_json("").is_none());
        assert!(
            parse_fwupdmgr_updates_json(r#"{"Devices": []}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn auto_update_timers_and_tracks_are_honest_across_distros() {
        // Ubuntu/Pop!_OS with apt-daily-upgrade.timer + stamp
        let apt_mgrs = detect_package_managers_from_signals(&PackageProbeSignals {
            has_apt: true,
            ..PackageProbeSignals::default()
        });
        let apt_status = assemble_system_update_status(
            &apt_mgrs,
            true,
            &AutoUpdateSignals {
                apt_timer_enabled: true,
                apt_upgrade_stamp_ms: Some(1_745_000_000_000),
                ..AutoUpdateSignals::default()
            },
            &[],
            Vec::new(),
            false,
            &[],
            None,
        );
        assert_eq!(apt_status.auto_update_enabled, Some(true));
        assert_eq!(
            apt_status.auto_update_schedule.as_deref(),
            Some("apt-daily-upgrade.timer (daily)")
        );
        assert_eq!(apt_status.last_run_at_ms, Some(1_745_000_000_000));
        assert_eq!(apt_status.tracks, vec!["os", "packages", "firmware"]);
        assert!(apt_status.supports_run);

        // Bluefin with rpm-ostreed-automatic.timer + flatpak + fwupd
        let bluefin_mgrs = detect_package_managers_from_signals(&PackageProbeSignals {
            has_rpm_ostree: true,
            has_flatpak: true,
            ..PackageProbeSignals::default()
        });
        let bluefin_status = assemble_system_update_status(
            &bluefin_mgrs,
            true,
            &AutoUpdateSignals {
                rpm_ostree_timer_enabled: true,
                rpm_ostree_last_run_ms: Some(1_745_100_000_000),
                ..AutoUpdateSignals::default()
            },
            &[],
            Vec::new(),
            true,
            &["Pending OSTree deployment staged for next boot".into()],
            None,
        );
        assert_eq!(bluefin_status.auto_update_enabled, Some(true));
        assert_eq!(
            bluefin_status.auto_update_schedule.as_deref(),
            Some("rpm-ostreed-automatic.timer")
        );
        assert_eq!(
            bluefin_status.tracks,
            vec!["ostree-image", "flatpak", "firmware"]
        );
        assert_eq!(bluefin_status.state, "reboot_required");
        assert!(bluefin_status.reboot_required);

        // NixOS declarative with nixos-upgrade.timer
        let nix_mgrs = detect_package_managers_from_signals(&PackageProbeSignals {
            is_nixos: true,
            ..PackageProbeSignals::default()
        });
        let nix_status = assemble_system_update_status(
            &nix_mgrs,
            false,
            &AutoUpdateSignals {
                nixos_upgrade_timer_enabled: true,
                ..AutoUpdateSignals::default()
            },
            &[],
            Vec::new(),
            false,
            &[],
            None,
        );
        assert_eq!(nix_status.auto_update_enabled, Some(true));
        assert_eq!(
            nix_status.auto_update_schedule.as_deref(),
            Some("nixos-upgrade.timer")
        );
        assert_eq!(nix_status.tracks, vec!["declarative-nixos"]);
        assert!(!nix_status.supports_run);

        // CachyOS (pacman) without auto-update timer -> honestly Some(false)
        let arch_mgrs = detect_package_managers_from_signals(&PackageProbeSignals {
            has_pacman: true,
            ..PackageProbeSignals::default()
        });
        let arch_status = assemble_system_update_status(
            &arch_mgrs,
            false,
            &AutoUpdateSignals::default(),
            &[],
            Vec::new(),
            false,
            &[],
            None,
        );
        assert_eq!(arch_status.auto_update_enabled, Some(false));
        assert!(arch_status.auto_update_schedule.is_none());
        assert_eq!(arch_status.tracks, vec!["os", "packages"]);
    }

    #[test]
    fn package_actions_dry_run_validation_elevation_and_nixos_declarative_boundary() {
        // 1. APT dry-run + upfront elevation check + injection rejection
        let apt = detect_package_managers_from_signals(&PackageProbeSignals {
            has_apt: true,
            ..PackageProbeSignals::default()
        });
        let dry = execute_package_action_with_managers(
            &apt,
            false,
            "pop-os",
            false,
            "install",
            &["ripgrep".into()],
            true,
        )
        .unwrap();
        assert_eq!(dry.outcome, "planned_dry_run");
        assert_eq!(
            dry.native_action.as_deref(),
            Some("DEBIAN_FRONTEND=noninteractive apt-get -y install ripgrep")
        );

        let bad_pkg = execute_package_action_with_managers(
            &apt,
            false,
            "pop-os",
            true,
            "install",
            &["foo;rm -rf /".into()],
            true,
        );
        assert!(matches!(bad_pkg, Err(S2Error::Parse { .. })));

        let unpriv = execute_package_action_with_managers(
            &apt,
            false,
            "pop-os",
            false,
            "upgrade",
            &[],
            false,
        );
        match unpriv {
            Err(S2Error::Adapter(msg)) => assert!(msg.contains("elevation required")),
            other => panic!("expected elevation error, got {other:?}"),
        }

        // 2. Pacman dry-run uses checkupdates (never pacman -Sy!)
        let pacman = detect_package_managers_from_signals(&PackageProbeSignals {
            has_pacman: true,
            has_checkupdates: true,
            ..PackageProbeSignals::default()
        });
        let pac_refresh = execute_package_action_with_managers(
            &pacman,
            true,
            "cachyos",
            false,
            "refresh",
            &[],
            true,
        )
        .unwrap();
        assert_eq!(pac_refresh.native_action.as_deref(), Some("checkupdates"));

        // 3. Alpine apk & Void xbps & Bluefin rpm-ostree dry-runs
        let apk = detect_package_managers_from_signals(&PackageProbeSignals {
            has_apk: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(
            execute_package_action_with_managers(
                &apk,
                false,
                "alpine",
                false,
                "remove",
                &["curl".into()],
                true
            )
            .unwrap()
            .native_action
            .as_deref(),
            Some("apk del curl")
        );

        let xbps = detect_package_managers_from_signals(&PackageProbeSignals {
            has_xbps: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(
            execute_package_action_with_managers(&xbps, false, "void", false, "upgrade", &[], true)
                .unwrap()
                .native_action
                .as_deref(),
            Some("xbps-install -Suy")
        );

        let ostree = detect_package_managers_from_signals(&PackageProbeSignals {
            has_rpm_ostree: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(
            execute_package_action_with_managers(
                &ostree,
                false,
                "bluefin",
                false,
                "install",
                &["htop".into()],
                true
            )
            .unwrap()
            .native_action
            .as_deref(),
            Some("rpm-ostree install htop")
        );

        // 4. NixOS honest declarative boundary
        let nix = detect_package_managers_from_signals(&PackageProbeSignals {
            is_nixos: true,
            ..PackageProbeSignals::default()
        });
        let nix_dry = execute_package_action_with_managers(
            &nix,
            false,
            "nixos-box",
            false,
            "upgrade",
            &[],
            true,
        )
        .unwrap();
        assert_eq!(nix_dry.outcome, "planned_dry_run");
        assert!(nix_dry.message.contains("nixos-rebuild"));

        let nix_live = execute_package_action_with_managers(
            &nix,
            false,
            "nixos-box",
            true,
            "install",
            &["ripgrep".into()],
            false,
        );
        match nix_live {
            Err(S2Error::CapabilityUnavailable { reason, .. }) => {
                assert!(reason.contains("nixos-rebuild"));
                assert!(reason.contains("/etc/nixos/configuration.nix"));
            }
            other => panic!("expected CapabilityUnavailable on NixOS, got {other:?}"),
        }
    }

    #[test]
    fn system_update_run_dry_run_plans_scopes_auto_reboot_and_nixos_honesty() {
        let jobs = UpdateJobManager::new();
        let power = Arc::new(PowerActionScheduler::new());

        // Bluefin with flatpak + fwupdmgr + auto_reboot
        let bluefin = detect_package_managers_from_signals(&PackageProbeSignals {
            has_rpm_ostree: true,
            has_flatpak: true,
            has_fwupdmgr: true,
            ..PackageProbeSignals::default()
        });
        let receipt = execute_system_update_run_with_managers(
            InitSystem::Systemd,
            &bluefin,
            true,
            false,
            "bluefin-host",
            false,
            &jobs,
            &power,
            UpdateScope::All,
            true,
            true,
        )
        .unwrap();
        assert_eq!(receipt.outcome, "planned_dry_run");
        let native = receipt.native_action.unwrap();
        assert!(native.contains("rpm-ostree upgrade"));
        assert!(native.contains("flatpak update -y"));
        assert!(native.contains("fwupdmgr update -y --no-reboot-check"));
        assert!(native.contains("systemctl reboot"));

        // Firmware-only without fwupdmgr returns honest CapabilityUnavailable
        let err = execute_system_update_run_with_managers(
            InitSystem::Systemd,
            &bluefin,
            false,
            false,
            "bluefin-host",
            true,
            &jobs,
            &power,
            UpdateScope::Firmware,
            false,
            true,
        );
        assert!(matches!(err, Err(S2Error::CapabilityUnavailable { .. })));

        // Unprivileged live run fails upfront with elevation required
        let unpriv = execute_system_update_run_with_managers(
            InitSystem::Systemd,
            &bluefin,
            true,
            false,
            "bluefin-host",
            false,
            &jobs,
            &power,
            UpdateScope::Software,
            false,
            false,
        );
        match unpriv {
            Err(S2Error::Adapter(msg)) => assert!(msg.contains("elevation required")),
            other => panic!("expected elevation error, got {other:?}"),
        }

        // NixOS live run returns honest CapabilityUnavailable explaining nixos-rebuild
        let nix = detect_package_managers_from_signals(&PackageProbeSignals {
            is_nixos: true,
            ..PackageProbeSignals::default()
        });
        let nix_err = execute_system_update_run_with_managers(
            InitSystem::Systemd,
            &nix,
            false,
            false,
            "nixos-host",
            true,
            &jobs,
            &power,
            UpdateScope::All,
            false,
            false,
        );
        match nix_err {
            Err(S2Error::CapabilityUnavailable { reason, .. }) => {
                assert!(reason.contains("nixos-rebuild"));
            }
            other => panic!("expected CapabilityUnavailable on NixOS, got {other:?}"),
        }
    }

    #[test]
    fn active_job_merging_apt_security_scope_and_check_commands() {
        let apt = detect_package_managers_from_signals(&PackageProbeSignals {
            has_apt: true,
            has_fwupdmgr: true,
            ..PackageProbeSignals::default()
        });
        let check_cmds = plan_system_update_check_commands(&apt, false, true);
        assert_eq!(
            check_cmds,
            vec!["apt list --upgradable", "fwupdmgr get-updates --json"]
        );

        assert!(matches!(
            plan_system_update_steps(&apt, true, false, "fixture", UpdateScope::Security),
            Err(S2Error::CapabilityUnavailable { .. })
        ));
        let only =
            plan_system_update_steps(&apt, true, true, "fixture", UpdateScope::Security).unwrap();
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].program, "/usr/bin/python3");
        assert_eq!(only[0].args.last().unwrap(), "preview");
        let mut other = apt.clone();
        other[0].name = "pacman".into();
        assert!(
            plan_system_update_steps(&other, true, true, "fixture", UpdateScope::Security).is_err()
        );

        // Pacman without checkupdates falls back cleanly to read-only `pacman -Qu` (never `-Sy`)
        let pac = detect_package_managers_from_signals(&PackageProbeSignals {
            has_pacman: true,
            ..PackageProbeSignals::default()
        });
        assert_eq!(
            plan_system_update_check_commands(&pac, false, false),
            vec!["pacman -Qu"]
        );
        assert_eq!(
            plan_system_update_check_commands(&pac, true, false),
            vec!["checkupdates"]
        );

        // rpm-ostree per-package Upgraded diff
        let ostree_diff = "\
AvailableUpdate:\n\
        Version: 41.20260420.0\n\
  SecAdvisories: 1 important\n\
       Upgraded: kernel 6.11.4-301.fc41 -> 6.11.8-300.fc41\n\
                 openssl 3.2.2-8.fc41 -> 3.2.2-9.fc41\n";
        let diff_pkgs = parse_rpm_ostree_check(ostree_diff, "x86_64");
        assert_eq!(diff_pkgs.len(), 2);
        assert_eq!(diff_pkgs[0].name, "kernel");
        assert!(diff_pkgs.iter().all(|p| !p.security));
        assert_eq!(diff_pkgs[1].name, "openssl");

        // Active running job overrides idle state in assemble_system_update_status
        let job = s2_spec::UpdateJobSnapshot {
            job_id: "upd-42".into(),
            scope: "all".into(),
            state: "applying".into(),
            phase: "Upgrading APT packages".into(),
            started_at_ms: 1_745_000_000_000,
            updated_at_ms: 1_745_000_010_000,
            finished_at_ms: None,
            progress_pct: Some(50),
            reboot_required: false,
            log_tail: vec!["$ apt-get -y upgrade".into()],
            error: None,
        };
        let status = assemble_system_update_status(
            &apt,
            true,
            &AutoUpdateSignals::default(),
            &[],
            Vec::new(),
            false,
            &[],
            Some(job),
        );
        assert_eq!(status.state, "applying");
        assert_eq!(status.last_outcome, "in_progress");
        assert_eq!(status.active_job.as_ref().unwrap().job_id, "upd-42");
    }
}
