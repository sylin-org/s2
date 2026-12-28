use crate::command::run_cmd_capture_bounded_with_env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn read(path: impl AsRef<Path>) -> Option<String> {
    let v = fs::read_to_string(path).ok()?.trim().to_owned();
    (!v.is_empty()).then_some(v)
}
pub(crate) fn number(path: PathBuf) -> Option<f64> {
    read(path)?.parse::<u64>().ok().map(|v| v as f64)
}
pub(super) fn dirs(root: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}
pub(crate) fn tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .chain(
            [
                "/usr/local/bin",
                "/usr/local/sbin",
                "/run/current-system/profile/bin",
                "/run/current-system/profile/sbin",
                "/usr/bin",
                "/usr/sbin",
                "/bin",
                "/sbin",
                "/run/current-system/sw/bin",
                "/nix/var/nix/profiles/default/bin",
            ]
            .into_iter()
            .map(PathBuf::from),
        )
        .map(|p| p.join(name))
        .find(|p| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                p.is_file()
            }
        })
}
pub(super) fn command(name: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let program = tool(name)?;
    let out = run_cmd_capture_bounded_with_env(
        program.to_str()?,
        args,
        &[("LC_ALL", "C"), ("TZ", "UTC")],
        timeout,
        256 * 1024,
    )
    .ok()?;
    // smartctl encodes the drive's health in exit status bits.
    if (!out.success && name != "smartctl") || out.stdout.len() >= 256 * 1024 {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}
