//! Agnostic cross-OS software package & whole-machine update orchestration specs:
//! - `system.package.inventory` / `system.package.updates` / `system.package.manager.inventory`
//! - `system.update` / `system.update.check` / `system.update.install`
//!
//! Strictly `#![forbid(unsafe_code)]`, zero third-party dependencies beyond `serde` + `linqr`.

use linqr::prelude::*;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Native management paradigm of a host package manager so immutable (OSTree) and
/// declarative (NixOS) systems report honest boundaries instead of faking imperative installs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Queryable)]
#[linqr(rename_all = "snake_case")]
pub enum PackageParadigm {
    #[default]
    Imperative,
    ImageAtomic,
    Declarative,
}

impl PackageParadigm {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Imperative => "imperative",
            Self::ImageAtomic => "image_atomic",
            Self::Declarative => "declarative",
        }
    }
}

impl fmt::Display for PackageParadigm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detected package manager metadata on a host (`system.package.manager.inventory`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, linqr::Queryable)]
pub struct PackageManagerInfo {
    pub name: String,
    pub paradigm: PackageParadigm,
    pub supports_query: bool,
    pub supports_updates_check: bool,
    pub supports_upgrade: bool,
    pub supports_install_remove: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub detail: Option<String>,
}

/// Cross-OS Queryable software package record backing `system.package.inventory` and `system.package.updates`.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub available_version: Option<String>,
    pub manager: String,
    pub arch: String,
    pub summary: String,
    pub update_available: bool,
    pub security: bool,
    pub origin: String,
}

/// A host-resolved optional enhancement. IDs identify features, not native package names.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSuggestion {
    pub id: String,
    pub name: String,
    pub manager: String,
    pub category: String,
    pub capability: String,
    pub benefit: String,
    pub helper: String,
    pub reason: String,
    pub installable: bool,
}

/// Scope selector for `system.update.install` (`scope=all|software|security|firmware`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateScope {
    #[default]
    All,
    Software,
    Security,
    Firmware,
}

impl UpdateScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Software => "software",
            Self::Security => "security",
            Self::Firmware => "firmware",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" | "full" => Some(Self::All),
            "software" | "packages" | "os" => Some(Self::Software),
            "security" | "sec" => Some(Self::Security),
            "firmware" | "fw" | "uefi" | "bios" => Some(Self::Firmware),
            _ => None,
        }
    }
}

impl fmt::Display for UpdateScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Pending firmware / UEFI capsule update reported by `fwupdmgr` or OS firmware services.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareUpdateItem {
    pub device: String,
    pub current_version: String,
    pub available_version: String,
    pub summary: String,
}

/// Live or most-recent asynchronous whole-machine update job snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateJobSnapshot {
    pub job_id: String,
    pub scope: String,
    pub state: String,
    pub phase: String,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub finished_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub progress_pct: Option<u8>,
    pub reboot_required: bool,
    #[serde(default)]
    pub log_tail: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
}

impl UpdateJobSnapshot {
    /// Terminal failures must survive the merge with pending and reboot observations.
    pub fn failure_outcome(&self) -> Option<&'static str> {
        if self.finished_at_ms.is_none() {
            None
        } else if self.state == "incomplete" {
            Some("incomplete")
        } else if self.error.is_some() || self.state == "failed" {
            Some("failed")
        } else if matches!(self.state.as_str(), "completed" | "reboot_required") {
            None
        } else {
            Some("incomplete")
        }
    }
}

/// Whole-machine software + firmware auto-update status (`system.update`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemUpdateStatus {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_update_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_update_schedule: Option<String>,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_run_at_ms: Option<u64>,
    pub last_outcome: String,
    #[serde(default)]
    pub tracks: Vec<String>,
    pub pending_software_count: Option<u32>,
    pub pending_security_count: Option<u32>,
    pub pending_firmware_count: Option<u32>,
    #[serde(default)]
    pub firmware_updates: Vec<FirmwareUpdateItem>,
    pub reboot_required: bool,
    pub supports_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub active_job: Option<UpdateJobSnapshot>,
}

/// Validates a single package name argument so shell metacharacters, flags (`--foo`),
/// or path traversal tokens can never be injected into native package manager subprocesses.
pub fn validate_package_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("package name must not be empty".into());
    }
    if trimmed.len() > 128 {
        return Err(format!("package name `{trimmed}` exceeds 128 characters"));
    }
    if trimmed.starts_with('-') {
        return Err(format!(
            "package name `{trimmed}` must not start with `-` (looks like a CLI flag)"
        ));
    }
    if trimmed.contains("..") {
        return Err(format!("package name `{trimmed}` must not contain `..`"));
    }
    let valid = trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-' | b':' | b'@' | b'/')
    });
    if !valid {
        return Err(format!(
            "invalid package name `{trimmed}`: only ASCII alphanumerics and `._+-:@/` are permitted"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Parses optional arguments for `system.update.install` (`scope=all|software|security|firmware`,
/// `reboot=never|if_needed`).
pub fn parse_update_run_args(args: &[String]) -> Result<(UpdateScope, bool), String> {
    let mut scope = None;
    let mut auto_reboot = None;

    for raw in args {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((k, v)) = token.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "scope" if scope.is_some() => return Err("duplicate update scope".into()),
                "reboot" if auto_reboot.is_some() => return Err("duplicate reboot policy".into()),
                "scope" => {
                    scope = Some(UpdateScope::parse_str(val).ok_or_else(|| {
                        format!(
                            "invalid update scope `{val}` (expected: all | software | security | firmware)"
                        )
                    })?);
                }
                "reboot" => match val.to_ascii_lowercase().as_str() {
                    "never" | "false" | "no" | "off" => auto_reboot = Some(false),
                    "if_needed" | "auto" | "true" | "yes" => auto_reboot = Some(true),
                    other => {
                        return Err(format!(
                            "invalid reboot policy `{other}` (expected: never | if_needed)"
                        ));
                    }
                },
                other => {
                    return Err(format!(
                        "unsupported parameter `{other}` for `system.update.install` (supported: `scope=all|software|security|firmware`, `reboot=never|if_needed`)"
                    ));
                }
            }
        } else if let Some(parsed_scope) = UpdateScope::parse_str(token) {
            if scope.replace(parsed_scope).is_some() {
                return Err("duplicate update scope".into());
            }
        } else {
            return Err(format!(
                "unrecognized argument `{token}` for `system.update.install` (expected `scope=all|software|security|firmware` or `reboot=never|if_needed`)"
            ));
        }
    }

    Ok((scope.unwrap_or_default(), auto_reboot.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_name_validation_accepts_cross_os_names_and_rejects_injection() {
        assert_eq!(validate_package_name("ffmpeg").unwrap(), "ffmpeg");
        assert_eq!(
            validate_package_name("org.mozilla.firefox").unwrap(),
            "org.mozilla.firefox"
        );
        assert_eq!(validate_package_name("g++").unwrap(), "g++");
        assert_eq!(
            validate_package_name("Microsoft.PowerToys").unwrap(),
            "Microsoft.PowerToys"
        );
        assert_eq!(
            validate_package_name("sys-apps/ripgrep").unwrap(),
            "sys-apps/ripgrep"
        );

        assert!(validate_package_name("").is_err());
        assert!(validate_package_name("--force").is_err());
        assert!(validate_package_name("foo;rm -rf /").is_err());
        assert!(validate_package_name("foo && bar").is_err());
        assert!(validate_package_name("../etc/passwd").is_err());
    }

    #[test]
    fn update_run_args_parser_handles_scope_and_reboot() {
        assert_eq!(
            parse_update_run_args(&[]).unwrap(),
            (UpdateScope::All, false)
        );
        assert_eq!(
            parse_update_run_args(&["scope=security".into()]).unwrap(),
            (UpdateScope::Security, false)
        );
        assert_eq!(
            parse_update_run_args(&["firmware".into(), "reboot=if_needed".into()]).unwrap(),
            (UpdateScope::Firmware, true)
        );
        assert!(parse_update_run_args(&["scope=bogus".into()]).is_err());
        assert!(parse_update_run_args(&["reboot=always".into()]).is_err());
    }
}
