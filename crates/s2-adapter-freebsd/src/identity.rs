use s2_spec::{AdapterInfo, ElevationLevel};
use std::sync::OnceLock;

#[cfg(unix)]
use crate::cmd::{PROBE_TIMEOUT, run_cmd_capture};

/// Canonical cold adapter identifier for the native FreeBSD adapter.
pub const FREEBSD_ADAPTER_ID: &str = "freebsd/sysctl+zfs+rcd";

/// Cold, zero-I/O capability list advertised by the FreeBSD adapter.
pub const FREEBSD_CAPABILITIES: &[&str] = &[
    "sysctl",
    "zfs_arc",
    "zfs_pool_dedup",
    "geom_disks",
    "pciconf_topology",
    "rc_d",
    "sockstat_sockets",
    "oss_mixer",
];

/// Normalizes FreeBSD architecture labels (e.g. `hw.machine = "amd64"` -> `"x86_64"`,
/// `"arm64"` -> `"aarch64"`) for consistency with `s2-spec`.
pub fn normalize_freebsd_arch(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "amd64" | "x86_64" | "x64" => "x86_64".to_owned(),
        "arm64" | "aarch64" => "aarch64".to_owned(),
        "i386" | "x86" => "x86".to_owned(),
        "riscv64" => "riscv64".to_owned(),
        "powerpc64" => "powerpc64".to_owned(),
        "powerpc64le" => "powerpc64le".to_owned(),
        "" => normalize_host_arch(),
        other => other.to_owned(),
    }
}

fn normalize_host_arch() -> String {
    match std::env::consts::ARCH {
        "amd64" => "x86_64".to_owned(),
        "arm64" => "aarch64".to_owned(),
        other => other.to_owned(),
    }
}

/// Parses a numeric UID from `id -u` stdout.
pub fn parse_uid_output(output: &str) -> Option<u32> {
    output.trim().parse::<u32>().ok()
}

/// Parses a username from `id -un` stdout.
pub fn parse_username_output(output: &str) -> Option<String> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Maps FreeBSD UID to S² `ElevationLevel`: `uid == 0` -> `elevated`, else `standard`.
pub fn elevation_from_uid(uid: Option<u32>) -> ElevationLevel {
    match uid {
        Some(0) => ElevationLevel::elevated,
        _ => ElevationLevel::standard,
    }
}

/// Builds cold `AdapterInfo` for the FreeBSD adapter.
pub fn build_adapter_info(caller_user: String, elevation: ElevationLevel) -> AdapterInfo {
    AdapterInfo {
        adapter_id: FREEBSD_ADAPTER_ID.to_owned(),
        os_family: "freebsd".to_owned(),
        arch: normalize_host_arch(),
        caller_user,
        elevation,
        capabilities: FREEBSD_CAPABILITIES
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    }
}

fn env_user_fallback() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn detect_caller_identity() -> (String, ElevationLevel) {
    #[cfg(unix)]
    {
        let uid = run_cmd_capture("id", &["-u"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .and_then(|o| parse_uid_output(&o.stdout_string()));
        let user = run_cmd_capture("id", &["-un"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
            .and_then(|o| parse_username_output(&o.stdout_string()))
            .unwrap_or_else(env_user_fallback);
        (user, elevation_from_uid(uid))
    }

    #[cfg(not(unix))]
    {
        let user = env_user_fallback();
        let elevation = if user.eq_ignore_ascii_case("root") {
            ElevationLevel::elevated
        } else {
            ElevationLevel::standard
        };
        (user, elevation)
    }
}

/// Reads cached caller identity and elevation (via `id -u` / `id -un` with `USER` env fallback).
pub fn read_adapter_info() -> AdapterInfo {
    static CALLER_CACHE: OnceLock<(String, ElevationLevel)> = OnceLock::new();
    let (user, elevation) = CALLER_CACHE.get_or_init(detect_caller_identity);
    build_adapter_info(user.clone(), *elevation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_freebsd_architectures() {
        assert_eq!(normalize_freebsd_arch("amd64"), "x86_64");
        assert_eq!(normalize_freebsd_arch("AMD64\n"), "x86_64");
        assert_eq!(normalize_freebsd_arch("arm64"), "aarch64");
        assert_eq!(normalize_freebsd_arch("aarch64"), "aarch64");
        assert_eq!(normalize_freebsd_arch("i386"), "x86");
        assert_eq!(normalize_freebsd_arch("riscv64"), "riscv64");
    }

    #[test]
    fn parses_uid_and_maps_elevation() {
        assert_eq!(parse_uid_output("0\n"), Some(0));
        assert_eq!(parse_uid_output("1001\n"), Some(1001));
        assert_eq!(parse_uid_output("not-a-uid"), None);

        assert_eq!(elevation_from_uid(Some(0)), ElevationLevel::elevated);
        assert!(elevation_from_uid(Some(0)).is_privileged());
        assert_eq!(elevation_from_uid(Some(1001)), ElevationLevel::standard);
        assert!(!elevation_from_uid(Some(1001)).is_privileged());
        assert_eq!(elevation_from_uid(None), ElevationLevel::standard);
    }

    #[test]
    fn builds_cold_freebsd_adapter_info() {
        let info = build_adapter_info("admin".to_owned(), ElevationLevel::standard);
        assert_eq!(info.adapter_id, "freebsd/sysctl+zfs+rcd");
        assert_eq!(info.os_family, "freebsd");
        assert_eq!(info.caller_user, "admin");
        assert_eq!(info.elevation, ElevationLevel::standard);
        assert_eq!(
            info.capabilities,
            vec![
                "sysctl",
                "zfs_arc",
                "zfs_pool_dedup",
                "geom_disks",
                "pciconf_topology",
                "rc_d",
                "sockstat_sockets",
                "oss_mixer",
            ]
        );
    }
}
