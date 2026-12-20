use s2_spec::{AdapterInfo, ElevationLevel};
use std::fs;
use std::path::Path;

/// Detected Linux init/service supervisor flavor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitSystem {
    Systemd,
    OpenRc,
    Unknown,
}

impl InitSystem {
    /// Passive, zero-subprocess detection of the host init system.
    pub fn detect() -> Self {
        Self::detect_from_paths(
            Path::new("/run/systemd/system"),
            Path::new("/run/openrc"),
            Path::new("/sbin/rc-service"),
        )
    }

    pub fn detect_from_paths(
        systemd_run: &Path,
        openrc_run: &Path,
        openrc_bin: &Path,
    ) -> Self {
        if systemd_run.exists() {
            Self::Systemd
        } else if openrc_run.exists() || openrc_bin.exists() {
            Self::OpenRc
        } else {
            Self::Unknown
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::OpenRc => "openrc",
            Self::Unknown => "unknown",
        }
    }
}

/// Parses `(real_uid, effective_uid)` from `/proc/self/status` `Uid:` line without `unsafe`.
pub fn parse_proc_status_uids(status_text: &str) -> Option<(u32, u32)> {
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut parts = rest.split_whitespace();
            let real = parts.next()?.parse::<u32>().ok()?;
            let effective = parts
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(real);
            return Some((real, effective));
        }
    }
    None
}

/// Synthesizes S² `ElevationLevel` from real/effective UIDs and optional `SUDO_USER` marker.
pub fn elevation_from_uids(uids: Option<(u32, u32)>, has_sudo_user: bool) -> ElevationLevel {
    match uids {
        Some((0, 0)) if !has_sudo_user => ElevationLevel::system,
        Some((_, 0)) => ElevationLevel::elevated,
        _ => ElevationLevel::standard,
    }
}

/// Builds cold `AdapterInfo` for the Linux adapter.
pub fn build_adapter_info(
    init: InitSystem,
    caller_user: String,
    elevation: ElevationLevel,
) -> AdapterInfo {
    build_adapter_info_with_flags(init, caller_user, elevation, false)
}

/// Builds cold `AdapterInfo` for the Linux adapter with optional hardware capability flags.
pub fn build_adapter_info_with_flags(
    init: InitSystem,
    caller_user: String,
    elevation: ElevationLevel,
    has_nvidia_vram: bool,
) -> AdapterInfo {
    let mut capabilities = vec![
        "procfs".to_owned(),
        "procfs_storage_dedup".to_owned(),
        "sysfs_pci_usb".to_owned(),
        "sysfs_dm_slaves".to_owned(),
        "drm_vram".to_owned(),
    ];
    if has_nvidia_vram {
        capabilities.push("nvidia_vram".to_owned());
    }
    match init {
        InitSystem::Systemd => capabilities.push("systemd".to_owned()),
        InitSystem::OpenRc => capabilities.push("openrc".to_owned()),
        InitSystem::Unknown => {}
    }
    capabilities.push("proc_net_sockets".to_owned());

    AdapterInfo {
        adapter_id: format!("linux/procfs+sysfs+{}", init.as_str()),
        os_family: "linux".to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        caller_user,
        elevation,
        capabilities,
    }
}

/// Reads passive caller identity and elevation from env + `/proc/self/status`.
pub fn read_adapter_info(init: InitSystem) -> AdapterInfo {
    let caller_user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_owned());

    let uids = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| parse_proc_status_uids(&s));
    let has_sudo_user = std::env::var_os("SUDO_USER").is_some();
    let elevation = elevation_from_uids(uids, has_sudo_user);
    let has_nvidia_vram =
        Path::new("/proc/driver/nvidia/gpus").exists() || Path::new("/dev/nvidiactl").exists();

    build_adapter_info_with_flags(init, caller_user, elevation, has_nvidia_vram)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_status_uids_and_elevation() {
        let root_status = "Name:\ts2\nState:\tR (running)\nUid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\n";
        assert_eq!(parse_proc_status_uids(root_status), Some((0, 0)));
        assert_eq!(
            elevation_from_uids(Some((0, 0)), false),
            ElevationLevel::system
        );
        assert_eq!(
            elevation_from_uids(Some((0, 0)), true),
            ElevationLevel::elevated
        );

        let user_status = "Name:\ts2\nUid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_proc_status_uids(user_status), Some((1000, 1000)));
        assert_eq!(
            elevation_from_uids(Some((1000, 1000)), false),
            ElevationLevel::standard
        );

        let setuid_status = "Name:\ts2\nUid:\t1000\t0\t0\t0\n";
        assert_eq!(parse_proc_status_uids(setuid_status), Some((1000, 0)));
        assert_eq!(
            elevation_from_uids(Some((1000, 0)), false),
            ElevationLevel::elevated
        );
    }

    #[test]
    fn builds_adapter_info_for_systemd_and_openrc() {
        let sd = build_adapter_info(
            InitSystem::Systemd,
            "leo".to_owned(),
            ElevationLevel::standard,
        );
        assert_eq!(sd.adapter_id, "linux/procfs+sysfs+systemd");
        assert_eq!(sd.os_family, "linux");
        assert!(sd.capabilities.iter().any(|c| c == "systemd"));
        assert!(sd.capabilities.iter().any(|c| c == "drm_vram"));
        assert!(sd.capabilities.iter().any(|c| c == "procfs_storage_dedup"));
        assert!(sd.capabilities.iter().any(|c| c == "sysfs_dm_slaves"));
        assert!(!sd.capabilities.iter().any(|c| c == "nvidia_vram"));

        let nv = build_adapter_info_with_flags(
            InitSystem::Systemd,
            "leo".to_owned(),
            ElevationLevel::standard,
            true,
        );
        assert!(nv.capabilities.iter().any(|c| c == "nvidia_vram"));

        let rc = build_adapter_info(
            InitSystem::OpenRc,
            "root".to_owned(),
            ElevationLevel::system,
        );
        assert_eq!(rc.adapter_id, "linux/procfs+sysfs+openrc");
        assert!(rc.capabilities.iter().any(|c| c == "openrc"));
        assert!(rc.elevation.is_privileged());
    }
}
