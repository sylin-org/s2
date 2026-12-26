//! Modular Linux desktop / GUI sub-adapters built around [`LinuxDesktopAdapter`].
//!
//! Dispatches display monitor enumeration, screenshot capture, and desktop appearance
//! reads/writes to dedicated per-stack implementations (`cosmic`, `hyprland`, `kde`, `wlroots`,
//! `gnome`, `x11`, and `headless`) with clean cross-stack fallback ladders.

mod adapter;

pub mod cosmic;
pub mod dbus_portal;
pub mod gnome;
pub mod headless;
pub mod hyprland;
pub mod kde;
pub mod wlroots;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod wlroots_seat;
pub mod x11;

use crate::probe::{AppearanceBackend, CachedProbe, LinuxNamespaceProbe, resolve_probe};
use crate::command::{CmdOutput, command_in_path, non_empty_env, run_cmd_capture_bounded_with_env};
use crate::capabilities::capability_unavailable;
use s2_engine::S2Error;
use s2_engine::display::{EncodedDisplayImage, RawDisplayImage, resize_rgb_aspect, rgb_to_gray};
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayMonitorRecord};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const MONITOR_QUERY_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
const ENCODE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const MAX_MONITOR_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound for raw RGB24 / PPM P6 frame stdout (128 MiB handles up to 8K captures cleanly).
pub(crate) const MAX_CAPTURE_BYTES: usize = 128 * 1024 * 1024;
/// Upper bound for encoded JPEG output captured from external Linux encoders.
const MAX_ENCODED_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_JPEG_QUALITY: u8 = 80;

// ============================================================================
// LINUX DESKTOP SUB-ADAPTER TRAIT & ZERO-ALLOCATION DISPATCHER
// ============================================================================

/// Pluggable Linux desktop / compositor sub-adapter boundary.
pub trait LinuxDesktopAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn appearance_backend(&self) -> AppearanceBackend;
    fn list_monitors(&self, probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord>;
    fn capture_rgb(
        &self,
        host: &str,
        probe: &LinuxNamespaceProbe,
        monitors: &[DisplayMonitorRecord],
        target: Option<&DisplayMonitorRecord>,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, S2Error>;
    fn read_theme(&self, fallback: &str) -> String;
    fn read_wallpaper(&self, fallback_path: &str, fallback_fit: &str) -> (String, String);
    fn read_color(&self, is_bg: bool, fallback: &str) -> String;
    fn set_theme(&self, theme: &str, dry_run: bool) -> Result<String, S2Error>;
    fn set_wallpaper(&self, img_path: &str, fit: &str, dry_run: bool) -> Result<String, S2Error>;
    fn set_color(&self, is_bg: bool, hex: &str, dry_run: bool) -> Result<String, S2Error>;
}

static COSMIC_DESKTOP: cosmic::CosmicDesktopAdapter = cosmic::CosmicDesktopAdapter;
static HYPRLAND_DESKTOP: hyprland::HyprlandDesktop = hyprland::HyprlandDesktop;
static KDE_PLASMA_DESKTOP: kde::KdePlasmaDesktop = kde::KdePlasmaDesktop;
static WLROOTS_DESKTOP: wlroots::WlrootsDesktop = wlroots::WlrootsDesktop;
static GNOME_DESKTOP: gnome::GnomeDesktop = gnome::GnomeDesktop;
static X11_DESKTOP: x11::X11Desktop = x11::X11Desktop;
static HEADLESS_DESKTOP: headless::HeadlessDesktop = headless::HeadlessDesktop;

static ALL_DESKTOP_ADAPTERS: [&'static dyn LinuxDesktopAdapter; 7] = [
    &COSMIC_DESKTOP,
    &HYPRLAND_DESKTOP,
    &KDE_PLASMA_DESKTOP,
    &WLROOTS_DESKTOP,
    &GNOME_DESKTOP,
    &X11_DESKTOP,
    &HEADLESS_DESKTOP,
];

/// Resolves the active zero-allocation [`LinuxDesktopAdapter`] for a probed Linux host.
pub fn resolve_desktop(probe: &LinuxNamespaceProbe) -> &'static dyn LinuxDesktopAdapter {
    match probe.appearance {
        AppearanceBackend::CosmicConfig => &COSMIC_DESKTOP,
        AppearanceBackend::Hyprland => &HYPRLAND_DESKTOP,
        AppearanceBackend::KdePlasma => &KDE_PLASMA_DESKTOP,
        AppearanceBackend::GnomeGsettings => &GNOME_DESKTOP,
        AppearanceBackend::GenericDesktop => {
            if probe.wayland {
                &WLROOTS_DESKTOP
            } else {
                &X11_DESKTOP
            }
        }
        AppearanceBackend::TtyAnsi => &HEADLESS_DESKTOP,
    }
}

/// Returns all registered Linux desktop sub-adapters in deterministic priority order:
/// COSMIC, Hyprland, KDE Plasma, wlroots, GNOME, X11, Headless.
pub fn all_desktop_adapters() -> &'static [&'static dyn LinuxDesktopAdapter] {
    &ALL_DESKTOP_ADAPTERS
}

// ============================================================================
// SESSION & BACKEND DETECTION
// ============================================================================

/// Parses the effective UID (second column of `Uid:`) from Linux `/proc/self/status` text.
#[cfg(any(unix, test))]
pub(crate) fn parse_effective_uid_from_proc_status(status: &str) -> Option<u32> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut cols = rest.split_whitespace();
            let real = cols.next();
            let effective = cols.next().or(real)?;
            return effective.parse::<u32>().ok();
        }
    }
    None
}

/// Returns `true` when `name` is a primary Wayland display socket (`wayland-<digits>`),
/// excluding `.lock` files and auxiliary render-node sockets such as COSMIC's `wayland-1-renderD128`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn is_wayland_socket_name(name: &str) -> bool {
    let Some(suffix) = name.strip_prefix("wayland-") else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

/// Filters and ranks candidate Wayland socket filenames from a runtime directory,
/// skipping `.lock` files and auxiliary `*-renderD*` sockets so `wayland-1` is chosen
/// over `wayland-1-renderD128`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn ranked_wayland_socket_names<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut candidates: Vec<(u32, String)> = names
        .into_iter()
        .filter(|name| is_wayland_socket_name(name))
        .map(|name| {
            let num = name
                .strip_prefix("wayland-")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(u32::MAX);
            (num, name.to_owned())
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.into_iter().map(|(_, name)| name).collect()
}

/// Parses an X11 Unix socket filename (e.g. `X0` -> `(0, ":0")`, `X1` -> `(1, ":1")`).
#[cfg(any(target_os = "linux", test))]
fn parse_x11_socket_name(name: &str) -> Option<(u32, String)> {
    let rest = name.strip_prefix('X')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u32 = rest.parse().ok()?;
    Some((num, format!(":{num}")))
}

/// Desktop & session bus environment variables extracted from a running desktop process's
/// `/proc/<pid>/environ` (critical on non-`systemd` distros such as Alpine OpenRC where
/// `dbus-run-session` places the session bus socket at a random `/tmp/dbus-*` path).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopProcEnv {
    pub dbus_session_bus_address: Option<String>,
    pub wayland_display: Option<String>,
    pub display: Option<String>,
    pub xdg_runtime_dir: Option<String>,
    pub xdg_current_desktop: Option<String>,
}

/// Parses NUL-delimited `/proc/<pid>/environ` bytes for desktop session variables
/// (`DBUS_SESSION_BUS_ADDRESS`, `WAYLAND_DISPLAY`, `DISPLAY`, `XDG_RUNTIME_DIR`,
/// `XDG_CURRENT_DESKTOP`).
pub fn parse_proc_environ_desktop_vars(raw: &[u8]) -> DesktopProcEnv {
    let mut env = DesktopProcEnv::default();
    for entry in raw.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(entry) else {
            continue;
        };
        let Some((key, raw_val)) = text.split_once('=') else {
            continue;
        };
        let val = raw_val.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "DBUS_SESSION_BUS_ADDRESS" => env.dbus_session_bus_address = Some(val.to_owned()),
            "WAYLAND_DISPLAY" => env.wayland_display = Some(val.to_owned()),
            "DISPLAY" => env.display = Some(val.to_owned()),
            "XDG_RUNTIME_DIR" => env.xdg_runtime_dir = Some(val.to_owned()),
            "XDG_CURRENT_DESKTOP" => env.xdg_current_desktop = Some(val.to_owned()),
            _ => {}
        }
    }
    env
}

/// Priority-ordered `/proc/<pid>/comm` names (including Linux's 15-character kernel truncation
/// forms `startplasma-way` and `dbus-run-sessio`) for graphical desktop session processes.
#[cfg(any(unix, test))]
const DESKTOP_PROCESS_PRIORITY: &[&str] = &[
    "cosmic-session",
    "cosmic-comp",
    "plasmashell",
    "kwin_wayland",
    "kwin_wayland_wr",
    "kwin_x11",
    "gnome-shell",
    "Hyprland",
    "sway",
    "startplasma-wayland",
    "startplasma-way",
    "plasma_session",
    "dbus-run-session",
    "dbus-run-sessio",
];

#[cfg(any(unix, test))]
fn desktop_process_rank(comm: &str) -> Option<usize> {
    let trimmed = comm.trim();
    DESKTOP_PROCESS_PRIORITY
        .iter()
        .position(|&name| name == trimmed)
}

#[cfg(unix)]
pub(crate) fn current_effective_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;

    if let Ok(status) = std::fs::read_to_string("/proc/self/status")
        && let Some(uid) = parse_effective_uid_from_proc_status(&status)
    {
        return Some(uid);
    }
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// Scans `/proc/<pid>/comm` and `/proc/<pid>/environ` for processes owned by the current UID
/// matching known graphical desktop session processes, recovering `DBUS_SESSION_BUS_ADDRESS` and
/// display variables on non-`systemd` hosts (`dbus-run-session` / OpenRC).
#[cfg(unix)]
pub fn discover_desktop_proc_environ() -> DesktopProcEnv {
    use std::os::unix::fs::MetadataExt;

    let Some(my_uid) = current_effective_uid() else {
        return DesktopProcEnv::default();
    };
    let Ok(entries) = fs::read_dir("/proc") else {
        return DesktopProcEnv::default();
    };

    let mut candidates: Vec<(u8, usize, DesktopProcEnv)> = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let pid_dir = entry.path();
        let Ok(meta) = fs::metadata(&pid_dir) else {
            continue;
        };
        if meta.uid() != my_uid {
            continue;
        }
        let Ok(comm) = fs::read_to_string(pid_dir.join("comm")) else {
            continue;
        };
        let Some(rank) = desktop_process_rank(&comm) else {
            continue;
        };
        let Ok(raw_env) = fs::read(pid_dir.join("environ")) else {
            continue;
        };
        let env = parse_proc_environ_desktop_vars(&raw_env);
        if env.dbus_session_bus_address.is_none()
            && env.wayland_display.is_none()
            && env.display.is_none()
            && env.xdg_runtime_dir.is_none()
            && env.xdg_current_desktop.is_none()
        {
            continue;
        }
        let dbus_tier = match env.dbus_session_bus_address.as_deref() {
            Some(addr)
                if dbus_portal::parse_dbus_unix_socket_path(addr).is_some_and(|p| p.exists()) =>
            {
                0
            }
            Some(_) => 1,
            None => 2,
        };
        candidates.push((dbus_tier, rank, env));
    }

    candidates.sort_by_key(|(tier, rank, _)| (*tier, *rank));

    let mut merged = DesktopProcEnv::default();
    for (_, _, cand) in candidates {
        if merged.dbus_session_bus_address.is_none() {
            merged.dbus_session_bus_address = cand.dbus_session_bus_address;
        }
        if merged.wayland_display.is_none() {
            merged.wayland_display = cand.wayland_display;
        }
        if merged.display.is_none() {
            merged.display = cand.display;
        }
        if merged.xdg_runtime_dir.is_none() {
            merged.xdg_runtime_dir = cand.xdg_runtime_dir;
        }
        if merged.xdg_current_desktop.is_none() {
            merged.xdg_current_desktop = cand.xdg_current_desktop;
        }
    }
    merged
}

/// Non-Unix stub so `s2-adapter-linux` compiles cleanly on Windows/non-Unix targets.
#[cfg(not(unix))]
pub fn discover_desktop_proc_environ() -> DesktopProcEnv {
    DesktopProcEnv::default()
}

/// Scans `/tmp/dbus-*` for a live Unix domain socket owned by the current effective UID.
#[cfg(unix)]
pub(crate) fn find_tmp_dbus_socket() -> Option<PathBuf> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::os::unix::net::UnixStream;

    let my_uid = current_effective_uid()?;
    let read_dir = fs::read_dir("/tmp").ok()?;
    let mut candidates: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for entry in read_dir.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        if !name.starts_with("dbus-") || name.len() <= "dbus-".len() {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_socket() || meta.uid() != my_uid {
            continue;
        }
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        candidates.push((mtime, name.to_owned(), path));
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates
        .into_iter()
        .map(|(_, _, path)| path)
        .find(|path| UnixStream::connect(path).is_ok())
}

#[cfg(target_os = "linux")]
fn find_active_wayland_socket(runtime_dir: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    let read_dir = std::fs::read_dir(runtime_dir).ok()?;
    let mut socket_names: Vec<String> = Vec::new();
    for entry in read_dir.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_wayland_socket_name(name) {
            continue;
        }
        let path = entry.path();
        let is_sock = entry.file_type().is_ok_and(|ft| ft.is_socket())
            || std::fs::metadata(&path).is_ok_and(|m| m.file_type().is_socket());
        if !is_sock {
            continue;
        }
        socket_names.push(name.to_owned());
    }

    ranked_wayland_socket_names(socket_names.iter().map(String::as_str))
        .into_iter()
        .find(|name| UnixStream::connect(runtime_dir.join(name)).is_ok())
}

#[cfg(target_os = "linux")]
fn find_active_x11_display(x11_dir: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    let read_dir = std::fs::read_dir(x11_dir).ok()?;
    let mut candidates: Vec<(u32, String, PathBuf)> = Vec::new();
    for entry in read_dir.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some((num, display_str)) = parse_x11_socket_name(name) else {
            continue;
        };
        let path = entry.path();
        let is_sock = entry.file_type().is_ok_and(|ft| ft.is_socket())
            || std::fs::metadata(&path).is_ok_and(|m| m.file_type().is_socket());
        if !is_sock {
            continue;
        }
        candidates.push((num, display_str, path));
    }

    candidates.sort_by_key(|(num, _, _)| *num);
    for (_, display_str, path) in &candidates {
        if UnixStream::connect(path).is_ok() {
            return Some(display_str.clone());
        }
    }
    None
}

/// Discovers graphical display environment variables `(WAYLAND_DISPLAY, DISPLAY, XDG_RUNTIME_DIR)`.
///
/// Honors explicit environment variables first. On Linux, when both `WAYLAND_DISPLAY` and `DISPLAY`
/// are unset (e.g. under `systemd` or SSH), scans `XDG_RUNTIME_DIR` (or `/run/user/<effective_uid>`)
/// for active `wayland-*` sockets (ignoring `.lock` files) and falls back to `/tmp/.X11-unix/X*`.
#[cfg(target_os = "linux")]
pub fn detect_display_env() -> (Option<String>, Option<String>, Option<String>) {
    let mut wayland_display = non_empty_env("WAYLAND_DISPLAY");
    let mut x11_display = non_empty_env("DISPLAY");
    let mut xdg_runtime_dir = non_empty_env("XDG_RUNTIME_DIR");

    if xdg_runtime_dir.is_none()
        && let Some(uid) = current_effective_uid()
    {
        let candidate = format!("/run/user/{uid}");
        if std::path::Path::new(&candidate).is_dir() {
            xdg_runtime_dir = Some(candidate);
        }
    }

    let mut checked_proc_env = false;
    if xdg_runtime_dir.is_none() {
        checked_proc_env = true;
        let proc_env = discover_desktop_proc_environ();
        xdg_runtime_dir = proc_env.xdg_runtime_dir;
        if wayland_display.is_none() {
            wayland_display = proc_env.wayland_display;
        }
        if x11_display.is_none() {
            x11_display = proc_env.display;
        }
    }

    if wayland_display.is_none() && x11_display.is_none() {
        if let Some(ref runtime_dir) = xdg_runtime_dir {
            wayland_display = find_active_wayland_socket(std::path::Path::new(runtime_dir));
        }
        if wayland_display.is_none() {
            x11_display = find_active_x11_display(std::path::Path::new("/tmp/.X11-unix"));
        }
        if wayland_display.is_none() && x11_display.is_none() && !checked_proc_env {
            let proc_env = discover_desktop_proc_environ();
            if xdg_runtime_dir.is_none() {
                xdg_runtime_dir = proc_env.xdg_runtime_dir;
            }
            wayland_display = proc_env.wayland_display;
            x11_display = proc_env.display;
        }
    }

    (wayland_display, x11_display, xdg_runtime_dir)
}

/// Discovers graphical display environment variables `(WAYLAND_DISPLAY, DISPLAY, XDG_RUNTIME_DIR)`.
#[cfg(not(target_os = "linux"))]
pub fn detect_display_env() -> (Option<String>, Option<String>, Option<String>) {
    (
        non_empty_env("WAYLAND_DISPLAY"),
        non_empty_env("DISPLAY"),
        non_empty_env("XDG_RUNTIME_DIR"),
    )
}

pub(crate) fn build_session_child_env(
    wayland: Option<String>,
    x11: Option<String>,
    runtime_dir: Option<String>,
    existing_dbus: Option<String>,
    has_bus_socket: bool,
    discovered_dbus: Option<String>,
) -> Vec<(&'static str, String)> {
    let mut envs = Vec::with_capacity(4);
    if let Some(w) = wayland {
        envs.push(("WAYLAND_DISPLAY", w));
    }
    if let Some(d) = x11 {
        envs.push(("DISPLAY", d));
    }
    let resolved_dbus = if existing_dbus.is_some() {
        None
    } else if has_bus_socket {
        runtime_dir
            .as_deref()
            .map(|rt| format!("unix:path={rt}/bus"))
    } else {
        discovered_dbus
    };
    if let Some(rt) = runtime_dir {
        envs.push(("XDG_RUNTIME_DIR", rt));
    }
    if let Some(addr) = resolved_dbus {
        envs.push(("DBUS_SESSION_BUS_ADDRESS", addr));
    }
    envs
}

pub(crate) fn display_child_env() -> Vec<(&'static str, String)> {
    let (wayland, x11, runtime_dir) = detect_display_env();
    let existing_dbus = non_empty_env("DBUS_SESSION_BUS_ADDRESS");
    #[cfg(unix)]
    let has_bus_socket = runtime_dir
        .as_deref()
        .is_some_and(|rt| std::path::Path::new(rt).join("bus").exists());
    #[cfg(not(unix))]
    let has_bus_socket = false;

    #[cfg(unix)]
    let discovered_dbus = if existing_dbus.is_none() && !has_bus_socket {
        let user_bus = current_effective_uid()
            .map(|uid| format!("/run/user/{uid}/bus"))
            .filter(|p| std::path::Path::new(p).exists())
            .map(|p| format!("unix:path={p}"));
        user_bus
            .or_else(|| discover_desktop_proc_environ().dbus_session_bus_address)
            .or_else(|| find_tmp_dbus_socket().map(|p| format!("unix:path={}", p.display())))
    } else {
        None
    };
    #[cfg(not(unix))]
    let discovered_dbus = None;

    build_session_child_env(
        wayland,
        x11,
        runtime_dir,
        existing_dbus,
        has_bus_socket,
        discovered_dbus,
    )
}

pub(crate) fn run_display_cmd(
    program: &str,
    args: &[&str],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let owned_env = display_child_env();
    let env_refs: Vec<(&str, &str)> = owned_env
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    run_cmd_capture_bounded_with_env(program, args, &env_refs, timeout, max_stdout_bytes)
}

/// Returns `true` when the current host exposes an active graphical display session
/// (via explicit `WAYLAND_DISPLAY`/`DISPLAY` env vars or auto-discovered Linux display sockets).
pub fn has_graphical_session() -> bool {
    let (wayland, x11, _) = detect_display_env();
    wayland.is_some() || x11.is_some()
}

/// Setup check item ID linking `system.display.virtual` to `s2 setup --check`.
pub const VIRTUAL_DISPLAY_SETUP_ITEM_ID: &str = "media-virtual-display";

/// Passive DRM connector power snapshot read from `/sys/class/drm/card*-*/{status,dpms}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrmDisplayPower {
    pub connected_outputs: Vec<String>,
    pub dpms_on: Vec<String>,
    pub dpms_sleeping: Vec<String>,
}

impl DrmDisplayPower {
    /// Returns `true` when at least one DRM display is connected, none are DPMS `On`,
    /// and at least one connected output is in DPMS `Off`/`Standby`/`Suspend`.
    pub fn all_sleeping(&self) -> bool {
        !self.connected_outputs.is_empty()
            && self.dpms_on.is_empty()
            && !self.dpms_sleeping.is_empty()
    }

    /// Returns a crisp diagnostic hint naming sleeping DRM outputs when `all_sleeping()` is true.
    pub fn sleep_hint(&self) -> Option<String> {
        if !self.all_sleeping() {
            return None;
        }
        Some(format!(
            "display output(s) [{}] are in DPMS Off/Standby power-save mode — compositor halted frame presentation; wake the display or disable idle screen-off",
            self.dpms_sleeping.join(", ")
        ))
    }
}

fn parse_drm_connector_name(dir_name: &str) -> Option<&str> {
    let rest = dir_name.strip_prefix("card")?;
    let (card_digits, connector) = rest.split_once('-')?;
    if card_digits.is_empty()
        || !card_digits.bytes().all(|b| b.is_ascii_digit())
        || connector.is_empty()
    {
        return None;
    }
    Some(connector)
}

/// Scans `<sys_root>/class/drm/card*-*` (skipping bare `card0`/`renderD128`) and classifies
/// connected DRM outputs by DPMS power state (`On` vs `Off`/`Standby`/`Suspend`).
pub fn probe_drm_display_power(sys_root: &Path) -> DrmDisplayPower {
    let mut power = DrmDisplayPower::default();
    let drm_dir = sys_root.join("class").join("drm");
    let Ok(entries) = fs::read_dir(&drm_dir) else {
        return power;
    };

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        let Some(connector) = parse_drm_connector_name(name_str) else {
            continue;
        };
        let path = entry.path();
        let Ok(status) = fs::read_to_string(path.join("status")) else {
            continue;
        };
        if !status.trim().eq_ignore_ascii_case("connected") {
            continue;
        }

        let conn_owned = connector.to_owned();
        power.connected_outputs.push(conn_owned.clone());

        if let Ok(dpms) = fs::read_to_string(path.join("dpms")) {
            let trimmed = dpms.trim();
            if trimmed.eq_ignore_ascii_case("on") {
                power.dpms_on.push(conn_owned);
            } else if trimmed.eq_ignore_ascii_case("off")
                || trimmed.eq_ignore_ascii_case("standby")
                || trimmed.eq_ignore_ascii_case("suspend")
            {
                power.dpms_sleeping.push(conn_owned);
            }
        }
    }

    power.connected_outputs.sort();
    power.connected_outputs.dedup();
    power.dpms_on.sort();
    power.dpms_on.dedup();
    power.dpms_sleeping.sort();
    power.dpms_sleeping.dedup();
    power
}

/// Parses `loginctl show-session <id> -p LockedHint --value` output (`yes`/`true`/`1`).
pub fn parse_locked_hint(raw: &str) -> bool {
    matches!(raw.trim().to_ascii_lowercase().as_str(), "yes" | "true" | "1")
}

fn is_graphical_session_locked() -> bool {
    let Some(session_id) = non_empty_env("XDG_SESSION_ID") else {
        return false;
    };
    if !command_in_path("loginctl") {
        return false;
    }
    let Ok(out) = run_cmd_capture_bounded_with_env(
        "loginctl",
        &[
            "show-session",
            &session_id,
            "-p",
            "LockedHint",
            "--value",
        ],
        &[],
        Duration::from_millis(1_000),
        4 * 1024,
    ) else {
        return false;
    };
    out.success && parse_locked_hint(&String::from_utf8_lossy(&out.stdout))
}

fn format_display_capture_diagnosis(
    sys_root: &Path,
    raw_error: &str,
    session_locked: bool,
) -> String {
    let mut hints = Vec::new();
    let power = probe_drm_display_power(sys_root);
    if let Some(sleep_hint) = power.sleep_hint()
        && !raw_error.contains(&sleep_hint)
    {
        hints.push(sleep_hint);
    }
    if session_locked && !raw_error.contains("LockedHint=yes") {
        hints.push("graphical session is locked (LockedHint=yes)".to_owned());
    }
    if hints.is_empty() {
        raw_error.to_owned()
    } else if raw_error.trim().is_empty() {
        hints.join("; ")
    } else {
        format!("{raw_error} — {}", hints.join("; "))
    }
}

/// Enriches a Linux display capture failure message with passive DRM DPMS power-save
/// and optional `loginctl` session-lock (`LockedHint`) diagnostics.
pub fn diagnose_display_capture_failure(sys_root: &Path, raw_error: &str) -> String {
    format_display_capture_diagnosis(sys_root, raw_error, is_graphical_session_locked())
}

fn enrich_capture_error_with_diagnostics(err: S2Error) -> S2Error {
    let sys_root = Path::new("/sys");
    match err {
        S2Error::Adapter(msg) => {
            S2Error::Adapter(diagnose_display_capture_failure(sys_root, &msg))
        }
        S2Error::CapabilityUnavailable {
            namespace,
            host,
            reason,
            siblings,
        } => S2Error::CapabilityUnavailable {
            namespace,
            host,
            reason: diagnose_display_capture_failure(sys_root, &reason),
            siblings,
        },
        other => other,
    }
}

/// Passive probe result for demand-activated headless virtual display runtimes (0% idle load).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDisplayProbe {
    pub backend: String,
    pub available: bool,
    pub detected_runtimes: Vec<String>,
    pub reason: Option<String>,
}

const VIRTUAL_DISPLAY_RUNTIMES: &[(&str, &str)] = &[
    ("weston", "linux/virtual-weston-headless"),
    ("cage", "linux/virtual-cage-headless"),
    ("sway", "linux/virtual-sway-headless"),
    ("Xvfb", "linux/virtual-xvfb"),
];

/// Classifies installed headless virtual display runtimes in native-first priority order:
/// `weston` > `cage` > `sway` > `Xvfb`. Pure and unit-testable (never spawns any process).
pub fn probe_virtual_display_runtimes(path_bins: &[&str]) -> VirtualDisplayProbe {
    let mut detected_runtimes = Vec::new();
    let mut selected_backend: Option<&str> = None;

    for &(bin, backend) in VIRTUAL_DISPLAY_RUNTIMES {
        if path_bins.contains(&bin) {
            if selected_backend.is_none() {
                selected_backend = Some(backend);
            }
            detected_runtimes.push(bin.to_owned());
        }
    }

    if let Some(backend) = selected_backend {
        VirtualDisplayProbe {
            backend: backend.to_owned(),
            available: true,
            detected_runtimes,
            reason: None,
        }
    } else {
        VirtualDisplayProbe {
            backend: "linux/virtual-none".to_owned(),
            available: false,
            detected_runtimes,
            reason: Some(
                "no headless virtual display runtime (`weston`, `cage`, `sway`, or `Xvfb`) found in PATH"
                    .to_owned(),
            ),
        }
    }
}

/// Passively probes `PATH` for headless virtual display runtimes (`weston`, `cage`, `sway`, `Xvfb`)
/// with strictly 0% idle load (never spawns any compositor or X server).
pub fn probe_live_virtual_display_runtimes() -> VirtualDisplayProbe {
    let mut found = Vec::with_capacity(VIRTUAL_DISPLAY_RUNTIMES.len());
    for &(bin, _) in VIRTUAL_DISPLAY_RUNTIMES {
        if command_in_path(bin) {
            found.push(bin);
        }
    }
    probe_virtual_display_runtimes(&found)
}

/// Returns the advertised `system.display.*` backend label for `probe`, or `None` on headless hosts.
pub fn display_backend_for_probe(probe: &LinuxNamespaceProbe) -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    if let Some(seat) = wlroots_seat::configured() {
        return seat.ok().map(|_| "linux/wlroots-seat");
    }
    if !probe.graphical {
        None
    } else if probe.appearance == AppearanceBackend::CosmicConfig && probe.wayland {
        Some("linux/cosmic-wayland")
    } else if probe.wayland {
        Some("linux/wayland")
    } else {
        Some("linux/x11")
    }
}

// ============================================================================
// SHARED MONITOR, IMAGE, FILE & TTY HELPERS
// ============================================================================

/// Sorts monitors deterministically (primary first, then `(x, y)` ascending, then `native_id`)
/// and assigns stable sequential IDs (`mon-1`, `mon-2`, ...).
pub fn finalize_monitors(mut monitors: Vec<DisplayMonitorRecord>) -> Vec<DisplayMonitorRecord> {
    monitors.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| a.x.cmp(&b.x))
            .then_with(|| a.y.cmp(&b.y))
            .then_with(|| a.native_id.cmp(&b.native_id))
    });
    if !monitors.is_empty() && !monitors.iter().any(|m| m.primary) {
        monitors[0].primary = true;
    }
    for (idx, mon) in monitors.iter_mut().enumerate() {
        mon.id = format!("mon-{}", idx + 1);
    }
    monitors
}

/// Resolves an optional monitor selector (`None` / `"primary"` / `id` / `native_id` / `name`).
///
/// When `monitor_key` is `None`, empty, or `"primary"`, returns the primary (or first) monitor,
/// or `Ok(None)` if `monitors` is empty (allowing whole-screen capture fallback).
/// When an explicit non-primary key is given and does not match any monitor, returns [`S2Error::NotFound`].
pub fn resolve_target_monitor<'a>(
    monitors: &'a [DisplayMonitorRecord],
    monitor_key: Option<&str>,
) -> Result<Option<&'a DisplayMonitorRecord>, S2Error> {
    let Some(raw_key) = monitor_key.map(str::trim).filter(|k| !k.is_empty()) else {
        return Ok(monitors.iter().find(|m| m.primary).or_else(|| monitors.first()));
    };

    if raw_key.eq_ignore_ascii_case("primary") {
        return Ok(monitors.iter().find(|m| m.primary).or_else(|| monitors.first()));
    }

    monitors
        .iter()
        .find(|m| {
            m.id.eq_ignore_ascii_case(raw_key)
                || m.native_id.eq_ignore_ascii_case(raw_key)
                || m.name.eq_ignore_ascii_case(raw_key)
        })
        .map(Some)
        .ok_or_else(|| S2Error::NotFound {
            domain: "system.display.inventory".into(),
            id: raw_key.to_owned(),
        })
}

pub(crate) fn default_scale() -> f64 {
    1.0
}

pub(crate) fn sanitize_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        (raw * 1000.0).round() / 1000.0
    } else {
        1.0
    }
}

pub(crate) fn sanitize_refresh_hz(raw: f64) -> u32 {
    if raw.is_finite() && raw > 0.0 {
        raw.round() as u32
    } else {
        0
    }
}

pub(crate) fn strip_file_uri(raw: &str) -> String {
    raw.strip_prefix("file://").unwrap_or(raw).to_owned()
}

pub(crate) fn emit_tty_osc_color(code: u8, hex: &str) {
    // Write OSC 10 (foreground) / OSC 11 (background) strictly to `/dev/tty` if a controlling
    // terminal exists — never pollute stdout/stderr (which may carry `--json` payloads).
    if let Ok(mut tty) = fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = write!(tty, "\x1b]{code};{hex}\x07");
        let _ = tty.flush();
    }
}

pub(crate) struct TempCaptureFile {
    pub(crate) path: PathBuf,
}

impl TempCaptureFile {
    pub(crate) fn new(ext: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("s2-spectacle-{pid}-{nanos}-{seq}.{ext}"));
        Self { path }
    }

    pub(crate) fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempCaptureFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(crate) struct RemoveFileOnDrop {
    pub(crate) path: PathBuf,
}

impl Drop for RemoveFileOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(crate) fn crop_rgb24(
    rgb: &[u8],
    img_w: u32,
    img_h: u32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
) -> Option<Vec<u8>> {
    if crop_w == 0
        || crop_h == 0
        || crop_x.checked_add(crop_w)? > img_w
        || crop_y.checked_add(crop_h)? > img_h
    {
        return None;
    }
    let src_stride = (img_w as usize).checked_mul(3)?;
    let dst_stride = (crop_w as usize).checked_mul(3)?;
    let expected_src = src_stride.checked_mul(img_h as usize)?;
    if rgb.len() < expected_src {
        return None;
    }
    let mut out = Vec::with_capacity(dst_stride.checked_mul(crop_h as usize)?);
    let x_off = (crop_x as usize).checked_mul(3)?;
    for row in 0..(crop_h as usize) {
        let sy = (crop_y as usize) + row;
        let row_start = sy * src_stride + x_off;
        out.extend_from_slice(&rgb[row_start..row_start + dst_stride]);
    }
    Some(out)
}

pub(crate) fn maybe_crop_to_monitor(
    img: (u32, u32, Vec<u8>),
    monitors: &[DisplayMonitorRecord],
    target: Option<&DisplayMonitorRecord>,
) -> (u32, u32, Vec<u8>) {
    let Some(mon) = target else {
        return img;
    };
    if monitors.len() <= 1 {
        return img;
    }
    let (img_w, img_h, ref rgb) = img;
    if mon.width == img_w && mon.height == img_h {
        return img;
    }
    let min_x = monitors.iter().map(|m| m.x).min().unwrap_or(0);
    let min_y = monitors.iter().map(|m| m.y).min().unwrap_or(0);
    let Ok(crop_x) = u32::try_from(mon.x - min_x) else {
        return img;
    };
    let Ok(crop_y) = u32::try_from(mon.y - min_y) else {
        return img;
    };
    if let Some(cropped) = crop_rgb24(rgb, img_w, img_h, crop_x, crop_y, mon.width, mon.height) {
        (mon.width, mon.height, cropped)
    } else {
        img
    }
}

pub(crate) fn read_bounded_file(path: &std::path::Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("failed to stat capture file `{}`: {e}", path.display()))?;
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "capture file `{}` exceeds {} byte limit",
            path.display(),
            max_bytes
        ));
    }
    std::fs::read(path)
        .map_err(|e| format!("failed to read capture file `{}`: {e}", path.display()))
}

// ============================================================================
// PURE-RUST NETPBM PPM P6 (BINARY RGB24) PARSER
// ============================================================================

fn read_ppm_token(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    loop {
        while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos < bytes.len() && bytes[*pos] == b'#' {
            while *pos < bytes.len() && bytes[*pos] != b'\n' && bytes[*pos] != b'\r' {
                *pos += 1;
            }
            continue;
        }
        break;
    }

    let start = *pos;
    while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b'#' {
        *pos += 1;
    }
    if *pos == start {
        return Err("unexpected end of PPM P6 header".into());
    }

    std::str::from_utf8(&bytes[start..*pos])
        .map(str::to_owned)
        .map_err(|_| "non-UTF-8 byte in PPM P6 header".into())
}

/// Parses a binary Netpbm PPM (`P6`) RGB24 buffer into `(width, height, rgb24_bytes)`.
///
/// Handles arbitrary `# comment` lines, whitespace variations, `maxval == 255` validation,
/// single-whitespace raster framing (so binary pixels starting with whitespace/comment bytes
/// are preserved intact), and checked payload bounds validation.
pub fn parse_ppm_p6(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut pos = 0usize;

    let magic = read_ppm_token(bytes, &mut pos)?;
    if magic != "P6" {
        return Err(format!("invalid PPM magic `{magic}` (expected `P6`)"));
    }

    let width_tok = read_ppm_token(bytes, &mut pos)?;
    let width: u32 = width_tok
        .parse()
        .map_err(|_| format!("invalid PPM width `{width_tok}`"))?;
    if width == 0 {
        return Err("PPM width must be greater than 0".into());
    }

    let height_tok = read_ppm_token(bytes, &mut pos)?;
    let height: u32 = height_tok
        .parse()
        .map_err(|_| format!("invalid PPM height `{height_tok}`"))?;
    if height == 0 {
        return Err("PPM height must be greater than 0".into());
    }

    let maxval_tok = read_ppm_token(bytes, &mut pos)?;
    let maxval: u32 = maxval_tok
        .parse()
        .map_err(|_| format!("invalid PPM maxval `{maxval_tok}`"))?;
    if maxval != 255 {
        return Err(format!("unsupported PPM maxval `{maxval}` (expected 255)"));
    }

    // Optional inline `# comment` immediately after maxval, terminated by newline.
    if bytes.get(pos) == Some(&b'#') {
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
    }

    // Netpbm P6 mandates strictly ONE whitespace byte between maxval and raw RGB raster data.
    match bytes.get(pos) {
        Some(&b) if b.is_ascii_whitespace() => pos += 1,
        Some(_) => {
            return Err("expected single whitespace separator after PPM P6 maxval".into());
        }
        None => {
            return Err("unexpected EOF immediately after PPM P6 maxval".into());
        }
    }

    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| format!("PPM P6 dimensions {width}x{height} overflow RGB24 buffer size"))?;

    let payload = &bytes[pos..];
    if payload.len() < expected_len {
        return Err(format!(
            "truncated PPM P6 pixel payload: expected {expected_len} bytes for {width}x{height}, got {}",
            payload.len()
        ));
    }

    Ok((width, height, payload[..expected_len].to_vec()))
}

/// Applies optional aspect-preserving downscaling (`opts.width < src_w`) and constructs a [`RawDisplayImage`].
pub fn finalize_captured_image(
    monitor_id: String,
    src_w: u32,
    src_h: u32,
    raw_rgb: Vec<u8>,
    opts: DisplayCaptureOptions,
) -> RawDisplayImage {
    let (width, height, rgb) = if let Some(target_w) = opts.width
        && target_w > 0
        && target_w < src_w
    {
        resize_rgb_aspect(&raw_rgb, src_w, src_h, target_w)
    } else {
        (src_w, src_h, raw_rgb)
    };

    RawDisplayImage {
        monitor_id,
        width,
        height,
        native_width: src_w,
        native_height: src_h,
        rgb,
    }
}

// ============================================================================
// MONITOR ENUMERATION & SCREENSHOT ORCHESTRATION
// ============================================================================

fn enumerate_monitors_with_probe(probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
    if !probe.graphical {
        return Vec::new();
    }

    let primary = resolve_desktop(probe);
    let primary_mons = primary.list_monitors(probe);
    if !primary_mons.is_empty() {
        return primary_mons;
    }

    let fallbacks: &[&'static dyn LinuxDesktopAdapter] = if probe.wayland {
        &[
            &COSMIC_DESKTOP,
            &HYPRLAND_DESKTOP,
            &KDE_PLASMA_DESKTOP,
            &WLROOTS_DESKTOP,
            &GNOME_DESKTOP,
            &X11_DESKTOP,
        ]
    } else {
        &[&X11_DESKTOP, &KDE_PLASMA_DESKTOP]
    };

    for &adapter in fallbacks {
        if adapter.id() == primary.id() {
            continue;
        }
        let mons = adapter.list_monitors(probe);
        if !mons.is_empty() {
            return mons;
        }
    }

    Vec::new()
}

/// Lists connected display monitors on graphical Linux hosts, or returns an empty `Vec` on headless hosts.
pub fn namespace_display_monitors(
    cache: &Mutex<Option<CachedProbe>>,
) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
    #[cfg(target_os = "linux")]
    if let Some(seat) = wlroots_seat::configured() {
        return seat.and_then(|s| s.monitors()).map_err(S2Error::Adapter);
    }
    let probe = resolve_probe(cache);
    Ok(enumerate_monitors_with_probe(&probe))
}

fn combine_capture_error(prev: Option<S2Error>, next: S2Error) -> S2Error {
    match prev {
        None => next,
        Some(prev_err) => match next {
            S2Error::CapabilityUnavailable { .. } => next,
            other => S2Error::Adapter(format!("{prev_err}; fallback {other}")),
        },
    }
}

/// Captures an RGB24 screenshot of the primary display or a specific monitor (`monitor_key`).
pub fn capture_display_screenshot(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
    monitor_key: Option<&str>,
    opts: DisplayCaptureOptions,
) -> Result<RawDisplayImage, S2Error> {
    let probe = resolve_probe(cache);
    let namespace = match monitor_key {
        Some(id) => format!("system.display/{id}.capture"),
        None => "system.display.capture".into(),
    };

    #[cfg(target_os = "linux")]
    if let Some(seat) = wlroots_seat::configured() {
        let unavailable = |reason| capability_unavailable(&probe, host, &namespace, reason);
        let seat = seat.map_err(unavailable)?;
        let monitors = seat.monitors().map_err(unavailable)?;
        let target = resolve_target_monitor(&monitors, monitor_key)?
            .ok_or_else(|| unavailable("No active wlroots output".to_owned()))?;
        let (w, h, rgb) = seat.capture(target).map_err(unavailable)?;
        return Ok(finalize_captured_image(target.id.clone(), w, h, rgb, opts));
    }

    if !probe.graphical {
        return Err(capability_unavailable(
            &probe,
            host,
            &namespace,
            "host is running headless without a graphical display session (neither WAYLAND_DISPLAY nor DISPLAY is set)",
        ));
    }

    let monitors = enumerate_monitors_with_probe(&probe);
    let target = resolve_target_monitor(&monitors, monitor_key)?;
    let monitor_id = target.map_or_else(|| "mon-1".to_owned(), |m| m.id.clone());

    let primary = resolve_desktop(&probe);
    let mut candidates: Vec<&'static dyn LinuxDesktopAdapter> = Vec::with_capacity(6);
    candidates.push(primary);

    let fallbacks: &[&'static dyn LinuxDesktopAdapter] = if probe.wayland {
        // `HyprlandDesktop` and `WlrootsDesktop` both capture via `grim`, and `CosmicDesktopAdapter`
        // already falls back to `xdg-desktop-portal`; deduplicate below so failing backends are
        // never retried redundantly.
        &[
            &COSMIC_DESKTOP,
            &HYPRLAND_DESKTOP,
            &KDE_PLASMA_DESKTOP,
            &GNOME_DESKTOP,
        ]
    } else {
        &[&X11_DESKTOP]
    };

    let primary_uses_grim = matches!(primary.id(), "hyprland" | "wlroots");
    let primary_uses_portal = matches!(primary.id(), "cosmic" | "gnome");
    for &adapter in fallbacks {
        if adapter.id() == primary.id() {
            continue;
        }
        if primary_uses_grim && matches!(adapter.id(), "hyprland" | "wlroots") {
            continue;
        }
        if primary_uses_portal && adapter.id() == "gnome" {
            continue;
        }
        candidates.push(adapter);
    }

    let mut combined_err: Option<S2Error> = None;
    for adapter in candidates {
        match adapter.capture_rgb(host, &probe, &monitors, target) {
            Ok(Some((src_w, src_h, raw_rgb))) => {
                return Ok(finalize_captured_image(
                    monitor_id,
                    src_w,
                    src_h,
                    raw_rgb,
                    opts,
                ));
            }
            Ok(None) => {}
            Err(err) => {
                combined_err = Some(combine_capture_error(combined_err, err));
            }
        }
    }

    if let Some(err) = combined_err {
        return Err(enrich_capture_error_with_diagnostics(err));
    }

    let raw_reason = if probe.wayland {
        "Wayland screenshot capture requires `cosmic-screenshot` (COSMIC), `grim` (wlroots/Hyprland/Sway), `spectacle` (KDE Plasma), or a reachable D-Bus session bus (`xdg-desktop-portal`)"
    } else {
        "X11 screenshot capture requires `import` (ImageMagick) or `ffmpeg` in PATH (install e.g. `sudo apt install imagemagick` or `sudo apt install ffmpeg`)"
    };
    let diagnosed = diagnose_display_capture_failure(Path::new("/sys"), raw_reason);
    Err(capability_unavailable(&probe, host, &namespace, diagnosed))
}

// ============================================================================
// DISPLAY IMAGE ENCODER CAPABILITY LADDER (CJPEG / FFMPEG / CONVERT -> RUST PNG)
// ============================================================================

/// Cached PATH availability of external Linux JPEG display image encoders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayEncoderProbe {
    pub has_ffmpeg: bool,
    pub has_cjpeg: bool,
    pub has_convert: bool,
}

/// Performs a fast `PATH` lookup for supported Linux JPEG encoders (`cjpeg`, `ffmpeg`, `convert`).
pub fn probe_display_encoders() -> DisplayEncoderProbe {
    DisplayEncoderProbe {
        has_ffmpeg: command_in_path("ffmpeg"),
        has_cjpeg: command_in_path("cjpeg"),
        has_convert: command_in_path("convert"),
    }
}

/// Builds the ordered list of advertised Linux display image encoders from PATH availability.
///
/// Mirrors the runtime JPEG try order (`cjpeg` -> `ffmpeg` -> `convert`) and always appends
/// the guaranteed pure-Rust PNG fallbacks (`rust/deflate-png`, `rust/raw-png`).
pub fn build_linux_display_encoders(
    has_ffmpeg: bool,
    has_cjpeg: bool,
    has_convert: bool,
) -> Vec<String> {
    let mut encoders = Vec::with_capacity(5);
    if has_cjpeg {
        encoders.push("linux/libjpeg-turbo".to_owned());
    }
    if has_ffmpeg {
        encoders.push("linux/ffmpeg-jpeg".to_owned());
    }
    if has_convert {
        encoders.push("linux/imagemagick-jpeg".to_owned());
    }
    encoders.push("rust/deflate-png".to_owned());
    encoders.push("rust/raw-png".to_owned());
    encoders
}

/// Returns the cached list of display image encoders available on this Linux host.
pub fn display_encoders(cache: &OnceLock<DisplayEncoderProbe>) -> Vec<String> {
    let probe = *cache.get_or_init(probe_display_encoders);
    build_linux_display_encoders(probe.has_ffmpeg, probe.has_cjpeg, probe.has_convert)
}

/// Encodes a [`RawDisplayImage`] into a binary Netpbm buffer suitable for stdin piping:
/// - `DisplayColorMode::Rgb` -> binary PPM `P6` (`width * height * 3` bytes)
/// - `DisplayColorMode::Gray` -> binary PGM `P5` (`width * height` bytes via BT.709 `rgb_to_gray`)
///
/// Returns `None` if dimensions are zero, overflow, or `img.rgb` is shorter than `width * height * 3`.
pub fn encode_pnm_for_stdin(img: &RawDisplayImage, mode: DisplayColorMode) -> Option<Vec<u8>> {
    if img.width == 0 || img.height == 0 {
        return None;
    }
    let expected_rgb = (img.width as usize)
        .checked_mul(img.height as usize)?
        .checked_mul(3)?;
    let rgb = img.rgb.get(..expected_rgb)?;

    match mode {
        DisplayColorMode::Rgb => {
            let header = format!("P6\n{} {}\n255\n", img.width, img.height);
            let mut out = Vec::with_capacity(header.len() + rgb.len());
            out.extend_from_slice(header.as_bytes());
            out.extend_from_slice(rgb);
            Some(out)
        }
        DisplayColorMode::Gray => {
            let gray = rgb_to_gray(rgb);
            let header = format!("P5\n{} {}\n255\n", img.width, img.height);
            let mut out = Vec::with_capacity(header.len() + gray.len());
            out.extend_from_slice(header.as_bytes());
            out.extend_from_slice(&gray);
            Some(out)
        }
    }
}

/// Builds `cjpeg` (libjpeg-turbo) CLI arguments for stdin PNM -> stdout JPEG encoding.
pub fn build_cjpeg_args(quality: u8) -> Vec<String> {
    vec!["-quality".to_owned(), quality.clamp(1, 100).to_string()]
}

/// Builds `ffmpeg` CLI arguments for raw stdin (`rgb24` or `gray`) -> single-frame MJPEG stdout.
pub fn build_ffmpeg_mjpeg_args(width: u32, height: u32, mode: DisplayColorMode) -> Vec<String> {
    let pix_fmt = match mode {
        DisplayColorMode::Rgb => "rgb24",
        DisplayColorMode::Gray => "gray",
    };
    vec![
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-f".to_owned(),
        "rawvideo".to_owned(),
        "-pix_fmt".to_owned(),
        pix_fmt.to_owned(),
        "-s".to_owned(),
        format!("{width}x{height}"),
        "-i".to_owned(),
        "pipe:0".to_owned(),
        "-frames:v".to_owned(),
        "1".to_owned(),
        "-f".to_owned(),
        "image2pipe".to_owned(),
        "-vcodec".to_owned(),
        "mjpeg".to_owned(),
        "-q:v".to_owned(),
        "4".to_owned(),
        "pipe:1".to_owned(),
    ]
}

/// Builds ImageMagick `convert` CLI arguments for stdin PNM -> stdout JPEG encoding.
pub fn build_convert_jpeg_args(mode: DisplayColorMode, quality: u8) -> Vec<String> {
    let input_spec = match mode {
        DisplayColorMode::Rgb => "ppm:-",
        DisplayColorMode::Gray => "pgm:-",
    };
    vec![
        input_spec.to_owned(),
        "-quality".to_owned(),
        quality.clamp(1, 100).to_string(),
        "jpeg:-".to_owned(),
    ]
}

/// Validates that `bytes` begins with the JPEG Start-Of-Image (SOI) marker `0xFF 0xD8`.
pub fn is_valid_jpeg_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8])
}

fn run_cmd_with_stdin_capture_bounded(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let payload = stdin_bytes.to_vec();
    let stdin_pipe = child.stdin.take();
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let writer_handle = thread::spawn(move || {
        if let Some(mut pipe) = stdin_pipe {
            let _ = pipe.write_all(&payload);
            let _ = pipe.flush();
        }
    });
    let (done, wake) = std::sync::mpsc::channel();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.take(max_stdout_bytes as u64).read_to_end(&mut buf);
        }
        let _ = done.send(());
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.take(64 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = writer_handle.join();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(format!(
                        "`{program}` timed out after {}ms",
                        timeout.as_millis()
                    ));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) =
                    wake.recv_timeout(remaining.min(Duration::from_millis(8)))
                {
                    thread::sleep(remaining.min(Duration::from_micros(250)));
                }
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer_handle.join();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!("failed waiting for `{program}`: {e}"));
            }
        }
    };

    let _ = writer_handle.join();
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();

    if !status.success() {
        let err_text = String::from_utf8_lossy(&stderr);
        return Err(format!("`{program}` exited with error: {}", err_text.trim()));
    }

    Ok(stdout)
}

fn encode_display_image_with_probe(
    probe: DisplayEncoderProbe,
    img: &RawDisplayImage,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
) -> Option<EncodedDisplayImage> {
    // For lossless (`Auto` / `Lossless`), return `None` immediately so S² uses the zero-subprocess,
    // sub-millisecond in-process `rust/deflate-png` encoder.
    if !prefer_jpeg {
        return None;
    }

    if !probe.has_cjpeg && !probe.has_ffmpeg && !probe.has_convert {
        return None;
    }

    if img.width == 0 || img.height == 0 {
        return None;
    }
    let expected_src_rgb = (img.width as usize)
        .checked_mul(img.height as usize)?
        .checked_mul(3)?;
    if img.rgb.len() < expected_src_rgb {
        return None;
    }

    let owned_resized: Option<RawDisplayImage> = if let Some(target_w) = opts.width
        && target_w > 0
        && target_w < img.width
    {
        let (rw, rh, rgb) =
            resize_rgb_aspect(&img.rgb[..expected_src_rgb], img.width, img.height, target_w);
        Some(RawDisplayImage {
            monitor_id: img.monitor_id.clone(),
            width: rw,
            height: rh,
            native_width: img.native_width,
            native_height: img.native_height,
            rgb,
        })
    } else {
        None
    };
    let target = owned_resized.as_ref().unwrap_or(img);
    let expected_rgb = (target.width as usize)
        .checked_mul(target.height as usize)?
        .checked_mul(3)?;
    let rgb_slice = target.rgb.get(..expected_rgb)?;

    let mut pnm_cache: Option<Vec<u8>> = None;

    // 1. Prefer `cjpeg` (libjpeg-turbo): fast, lightweight native JPEG encoder via PNM stdin.
    if probe.has_cjpeg
        && let Some(pnm) = encode_pnm_for_stdin(target, opts.mode)
    {
        let owned_args = build_cjpeg_args(DEFAULT_JPEG_QUALITY);
        let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
        if let Ok(bytes) = run_cmd_with_stdin_capture_bounded(
            "cjpeg",
            &arg_refs,
            &pnm,
            ENCODE_TIMEOUT,
            MAX_ENCODED_IMAGE_BYTES,
        ) && is_valid_jpeg_bytes(&bytes)
        {
            return Some(EncodedDisplayImage {
                mime: "image/jpeg".to_owned(),
                encoder: "linux/libjpeg-turbo".to_owned(),
                bytes,
            });
        }
        pnm_cache = Some(pnm);
    }

    // 2. Fallback to `ffmpeg` MJPEG encoder via rawvideo stdin (`rgb24` or `gray`).
    if probe.has_ffmpeg {
        let owned_gray: Option<Vec<u8>> = match opts.mode {
            DisplayColorMode::Rgb => None,
            DisplayColorMode::Gray => Some(rgb_to_gray(rgb_slice)),
        };
        let raw_input = owned_gray.as_deref().unwrap_or(rgb_slice);
        let owned_args = build_ffmpeg_mjpeg_args(target.width, target.height, opts.mode);
        let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
        if let Ok(bytes) = run_cmd_with_stdin_capture_bounded(
            "ffmpeg",
            &arg_refs,
            raw_input,
            ENCODE_TIMEOUT,
            MAX_ENCODED_IMAGE_BYTES,
        ) && is_valid_jpeg_bytes(&bytes)
        {
            return Some(EncodedDisplayImage {
                mime: "image/jpeg".to_owned(),
                encoder: "linux/ffmpeg-jpeg".to_owned(),
                bytes,
            });
        }
    }

    // 3. Fallback to ImageMagick `convert` via PNM stdin -> JPEG stdout.
    if probe.has_convert {
        let pnm = match pnm_cache {
            Some(buf) => Some(buf),
            None => encode_pnm_for_stdin(target, opts.mode),
        };
        if let Some(pnm_bytes) = pnm {
            let owned_args = build_convert_jpeg_args(opts.mode, DEFAULT_JPEG_QUALITY);
            let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
            if let Ok(bytes) = run_cmd_with_stdin_capture_bounded(
                "convert",
                &arg_refs,
                &pnm_bytes,
                ENCODE_TIMEOUT,
                MAX_ENCODED_IMAGE_BYTES,
            ) && is_valid_jpeg_bytes(&bytes)
            {
                return Some(EncodedDisplayImage {
                    mime: "image/jpeg".to_owned(),
                    encoder: "linux/imagemagick-jpeg".to_owned(),
                    bytes,
                });
            }
        }
    }

    None
}

/// Optional Linux-native JPEG display encoder hook (`cjpeg` -> `ffmpeg` -> `convert`).
///
/// Returns `None` immediately when `prefer_jpeg` is `false` (or when no JPEG encoder succeeds)
/// so S² falls back cleanly to in-process `rust/deflate-png`.
pub fn encode_display_image(
    cache: &OnceLock<DisplayEncoderProbe>,
    img: &RawDisplayImage,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
) -> Option<EncodedDisplayImage> {
    if !prefer_jpeg {
        return None;
    }
    let probe = *cache.get_or_init(probe_display_encoders);
    encode_display_image_with_probe(probe, img, opts, true)
}

// ============================================================================
// UNIT TESTS (PURE RUST — RUNS ON BOTH WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::ProbeSignals;
    use crate::{InitSystem, LinuxAdapter};
    use s2_engine::MediaAdapter;
    use s2_spec::DisplayColorMode;

    #[test]
    fn resolve_desktop_dispatches_each_stack_and_all_desktop_adapters_is_deterministic() {
        let all_ids: Vec<&str> = all_desktop_adapters().iter().map(|a| a.id()).collect();
        assert_eq!(
            all_ids,
            vec![
                "cosmic",
                "hyprland",
                "kde-plasma",
                "wlroots",
                "gnome",
                "x11",
                "headless"
            ]
        );

        let cosmic = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-1".into()),
            xdg_current_desktop: Some("COSMIC".into()),
            has_gsettings: true,
            ..ProbeSignals::default()
        });
        assert_eq!(resolve_desktop(&cosmic).id(), "cosmic");
        assert_eq!(
            resolve_desktop(&cosmic).appearance_backend(),
            AppearanceBackend::CosmicConfig
        );
        assert_eq!(
            display_backend_for_probe(&cosmic),
            Some("linux/cosmic-wayland")
        );

        let hypr = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-1".into()),
            hyprland_signature: Some("abc".into()),
            has_hyprctl: true,
            ..ProbeSignals::default()
        });
        assert_eq!(resolve_desktop(&hypr).id(), "hyprland");
        assert_eq!(
            resolve_desktop(&hypr).appearance_backend(),
            AppearanceBackend::Hyprland
        );

        let kde = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("KDE".into()),
            has_kde_config: true,
            has_gsettings: true,
            ..ProbeSignals::default()
        });
        assert_eq!(resolve_desktop(&kde).id(), "kde-plasma");
        assert_eq!(
            resolve_desktop(&kde).appearance_backend(),
            AppearanceBackend::KdePlasma
        );

        let gnome = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("GNOME".into()),
            has_gsettings: true,
            ..ProbeSignals::default()
        });
        assert_eq!(resolve_desktop(&gnome).id(), "gnome");
        assert_eq!(
            resolve_desktop(&gnome).appearance_backend(),
            AppearanceBackend::GnomeGsettings
        );

        let wlroots = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("sway".into()),
            ..ProbeSignals::default()
        });
        assert_eq!(resolve_desktop(&wlroots).id(), "wlroots");
        assert_eq!(
            resolve_desktop(&wlroots).appearance_backend(),
            AppearanceBackend::GenericDesktop
        );

        let x11 = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            x11_display: Some(":0".into()),
            ..ProbeSignals::default()
        });
        assert_eq!(resolve_desktop(&x11).id(), "x11");
        assert_eq!(
            resolve_desktop(&x11).appearance_backend(),
            AppearanceBackend::GenericDesktop
        );

        let headless = LinuxNamespaceProbe::headless_stone();
        assert_eq!(resolve_desktop(&headless).id(), "headless");
        assert_eq!(
            resolve_desktop(&headless).appearance_backend(),
            AppearanceBackend::TtyAnsi
        );
    }

    #[test]
    fn parse_ppm_p6_handles_comments_whitespace_binary_pixels_and_rejects_invalid() {
        // Valid 2x2 P6 with comments and binary pixel bytes that happen to include
        // ASCII whitespace (0x0A, 0x20) and '#' (0x23) right at the start of the raster!
        let mut ppm = Vec::new();
        ppm.extend_from_slice(b"P6\n# captured by grim\n2 # width\n2\n# maxval\n255\n");
        let pixels: [u8; 12] = [
            0x20, 0x0A, 0x23, // pixel (0,0): space, newline, '#'
            0xFF, 0x00, 0x80, // pixel (1,0)
            0x01, 0x02, 0x03, // pixel (0,1)
            0xAA, 0xBB, 0xCC, // pixel (1,1)
        ];
        ppm.extend_from_slice(&pixels);

        let (w, h, rgb) = parse_ppm_p6(&ppm).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(rgb, pixels);

        // Valid compact header with spaces
        let mut compact = b"P6 1 1 255 ".to_vec();
        compact.extend_from_slice(&[10, 20, 30]);
        let (cw, ch, crgb) = parse_ppm_p6(&compact).unwrap();
        assert_eq!((cw, ch), (1, 1));
        assert_eq!(crgb, vec![10, 20, 30]);

        // Reject P3 (ASCII PPM), wrong maxval, zero dimensions, truncated payload, empty input
        assert!(parse_ppm_p6(b"P3\n1 1\n255\n0 0 0\n").is_err());
        assert!(parse_ppm_p6(b"P6\n1 1\n65535\n\x00\x00\x00\x00\x00\x00").is_err());
        assert!(parse_ppm_p6(b"P6\n0 10\n255\n").is_err());
        assert!(parse_ppm_p6(b"P6\n2 2\n255\n\x01\x02\x03").is_err());
        assert!(parse_ppm_p6(b"P6\n2 2\n255").is_err());
        assert!(parse_ppm_p6(b"").is_err());
    }

    #[test]
    fn target_monitor_resolution_command_builders_and_resize_work_deterministically() {
        let mons = x11::parse_xrandr_output(
            "DP-1 connected primary 1920x1080+0+0\n   1920x1080 60.00*\nHDMI-1 connected 1280x720+1920+0\n   1280x720 60.00*\n",
        );

        assert_eq!(
            resolve_target_monitor(&mons, None).unwrap().unwrap().id,
            "mon-1"
        );
        assert_eq!(
            resolve_target_monitor(&mons, Some("primary"))
                .unwrap()
                .unwrap()
                .id,
            "mon-1"
        );
        assert_eq!(
            resolve_target_monitor(&mons, Some("hdmi-1"))
                .unwrap()
                .unwrap()
                .id,
            "mon-2"
        );
        assert_eq!(
            resolve_target_monitor(&mons, Some("MON-2"))
                .unwrap()
                .unwrap()
                .native_id,
            "HDMI-1"
        );
        assert!(matches!(
            resolve_target_monitor(&mons, Some("DP-99")),
            Err(S2Error::NotFound { .. })
        ));

        // Command builders across submodules
        assert_eq!(
            hyprland::build_grim_args(Some(&mons[1])),
            vec!["-t", "ppm", "-o", "HDMI-1", "-"]
        );
        assert_eq!(hyprland::build_grim_args(None), vec!["-t", "ppm", "-"]);

        assert_eq!(
            x11::build_imagemagick_import_args(Some(&mons[1])),
            vec!["-window", "root", "-crop", "1280x720+1920+0", "ppm:-"]
        );
        assert_eq!(
            x11::build_imagemagick_import_args(None),
            vec!["-window", "root", "ppm:-"]
        );

        let (ff_args, is_raw) = x11::build_ffmpeg_x11grab_args(":0.0", Some(&mons[1]));
        assert!(is_raw);
        assert_eq!(
            ff_args,
            vec![
                "-loglevel",
                "error",
                "-f",
                "x11grab",
                "-video_size",
                "1280x720",
                "-i",
                ":0.0+1920,0",
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-",
            ]
        );

        // Downscaling preserves native_width/native_height while resizing rgb
        let raw_rgb = [0x40u8, 0x80u8, 0xC0u8].repeat(16 * 8);
        let scaled = finalize_captured_image(
            "mon-1".into(),
            16,
            8,
            raw_rgb,
            DisplayCaptureOptions {
                width: Some(8),
                mode: DisplayColorMode::Rgb,
                ..DisplayCaptureOptions::default()
            },
        );
        assert_eq!(scaled.monitor_id, "mon-1");
        assert_eq!((scaled.width, scaled.height), (8, 4));
        assert_eq!((scaled.native_width, scaled.native_height), (16, 8));
        assert_eq!(scaled.rgb.len(), 8 * 4 * 3);
    }

    #[test]
    fn build_linux_display_encoders_covers_all_probe_combinations() {
        assert_eq!(
            build_linux_display_encoders(false, false, false),
            vec!["rust/deflate-png", "rust/raw-png"]
        );
        assert_eq!(
            build_linux_display_encoders(false, true, false),
            vec!["linux/libjpeg-turbo", "rust/deflate-png", "rust/raw-png"]
        );
        assert_eq!(
            build_linux_display_encoders(true, false, false),
            vec!["linux/ffmpeg-jpeg", "rust/deflate-png", "rust/raw-png"]
        );
        assert_eq!(
            build_linux_display_encoders(false, false, true),
            vec!["linux/imagemagick-jpeg", "rust/deflate-png", "rust/raw-png"]
        );
        assert_eq!(
            build_linux_display_encoders(true, false, true),
            vec![
                "linux/ffmpeg-jpeg",
                "linux/imagemagick-jpeg",
                "rust/deflate-png",
                "rust/raw-png",
            ]
        );
        assert_eq!(
            build_linux_display_encoders(true, true, true),
            vec![
                "linux/libjpeg-turbo",
                "linux/ffmpeg-jpeg",
                "linux/imagemagick-jpeg",
                "rust/deflate-png",
                "rust/raw-png",
            ]
        );
    }

    #[test]
    fn encode_pnm_for_stdin_generates_valid_ppm_p6_and_pgm_p5_and_rejects_invalid() {
        let pixels: Vec<u8> = vec![
            255, 0, 0, // pure red
            0, 255, 0, // pure green
            0, 0, 255, // pure blue
            128, 128, 128, // mid gray
        ];
        let img = RawDisplayImage {
            monitor_id: "mon-1".into(),
            width: 2,
            height: 2,
            native_width: 2,
            native_height: 2,
            rgb: pixels.clone(),
        };

        // RGB -> PPM P6 (round-trips through parse_ppm_p6)
        let ppm = encode_pnm_for_stdin(&img, DisplayColorMode::Rgb).unwrap();
        assert!(ppm.starts_with(b"P6\n2 2\n255\n"));
        let (pw, ph, parsed_rgb) = parse_ppm_p6(&ppm).unwrap();
        assert_eq!((pw, ph), (2, 2));
        assert_eq!(parsed_rgb, pixels);

        // Gray -> PGM P5 matching BT.709 rgb_to_gray
        let pgm = encode_pnm_for_stdin(&img, DisplayColorMode::Gray).unwrap();
        let header = b"P5\n2 2\n255\n";
        assert!(pgm.starts_with(header));
        let expected_gray = rgb_to_gray(&pixels);
        assert_eq!(&pgm[header.len()..], expected_gray.as_slice());

        // Reject zero dimensions or truncated RGB buffers
        let zero_img = RawDisplayImage {
            width: 0,
            height: 2,
            ..img.clone()
        };
        assert!(encode_pnm_for_stdin(&zero_img, DisplayColorMode::Rgb).is_none());

        let short_img = RawDisplayImage {
            rgb: vec![1, 2, 3],
            ..img
        };
        assert!(encode_pnm_for_stdin(&short_img, DisplayColorMode::Rgb).is_none());
        assert!(encode_pnm_for_stdin(&short_img, DisplayColorMode::Gray).is_none());
    }

    #[test]
    fn encoder_command_arg_builders_and_jpeg_soi_validation() {
        assert_eq!(build_cjpeg_args(80), vec!["-quality", "80"]);
        assert_eq!(build_cjpeg_args(0), vec!["-quality", "1"]);
        assert_eq!(build_cjpeg_args(255), vec!["-quality", "100"]);

        assert_eq!(
            build_ffmpeg_mjpeg_args(256, 144, DisplayColorMode::Rgb),
            vec![
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                "256x144",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-vcodec",
                "mjpeg",
                "-q:v",
                "4",
                "pipe:1",
            ]
        );
        assert_eq!(
            build_ffmpeg_mjpeg_args(320, 180, DisplayColorMode::Gray),
            vec![
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "gray",
                "-s",
                "320x180",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-vcodec",
                "mjpeg",
                "-q:v",
                "4",
                "pipe:1",
            ]
        );

        assert_eq!(
            build_convert_jpeg_args(DisplayColorMode::Rgb, 80),
            vec!["ppm:-", "-quality", "80", "jpeg:-"]
        );
        assert_eq!(
            build_convert_jpeg_args(DisplayColorMode::Gray, 80),
            vec!["pgm:-", "-quality", "80", "jpeg:-"]
        );

        assert!(is_valid_jpeg_bytes(&[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(is_valid_jpeg_bytes(&[0xFF, 0xD8]));
        assert!(!is_valid_jpeg_bytes(&[0x89, b'P', b'N', b'G']));
        assert!(!is_valid_jpeg_bytes(&[0xFF]));
        assert!(!is_valid_jpeg_bytes(&[]));
    }

    #[test]
    fn encode_display_image_lossless_short_circuits_and_ladder_falls_back_to_deflate_png() {
        use s2_engine::encode_display_with_ladder;
        use s2_spec::DisplayCompression;

        let img = RawDisplayImage {
            monitor_id: "mon-1".into(),
            width: 8,
            height: 4,
            native_width: 8,
            native_height: 4,
            rgb: [0x20u8, 0x60u8, 0xA0u8].repeat(8 * 4),
        };

        // Even if every external encoder were available, `prefer_jpeg == false` returns `None`
        // immediately so S² uses zero-subprocess in-process `rust/deflate-png`.
        let all_present = DisplayEncoderProbe {
            has_ffmpeg: true,
            has_cjpeg: true,
            has_convert: true,
        };
        assert!(
            encode_display_image_with_probe(
                all_present,
                &img,
                DisplayCaptureOptions::default(),
                false,
            )
            .is_none()
        );

        // When no external JPEG encoder is installed, `prefer_jpeg == true` returns `None` cleanly.
        let none_present = DisplayEncoderProbe {
            has_ffmpeg: false,
            has_cjpeg: false,
            has_convert: false,
        };
        assert!(
            encode_display_image_with_probe(
                none_present,
                &img,
                DisplayCaptureOptions {
                    compression: DisplayCompression::Lossy,
                    ..DisplayCaptureOptions::default()
                },
                true,
            )
            .is_none()
        );

        // Trait integration on LinuxAdapter: always advertises rust fallbacks at tail,
        // returns `None` for lossless hook, and cleanly integrates with `encode_display_with_ladder`.
        let adapter = LinuxAdapter::with_init_system(InitSystem::Systemd);
        let advertised = adapter.display_encoders();
        assert!(advertised.len() >= 2);
        assert_eq!(
            &advertised[advertised.len() - 2..],
            &["rust/deflate-png".to_owned(), "rust/raw-png".to_owned()]
        );

        assert!(
            adapter
                .encode_display_image(&img, DisplayCaptureOptions::default(), false)
                .is_none()
        );

        let lossless = encode_display_with_ladder(
            &adapter,
            &img,
            DisplayCaptureOptions {
                compression: DisplayCompression::Auto,
                ..DisplayCaptureOptions::default()
            },
            false,
        );
        assert_eq!(lossless.mime, "image/png");
        assert_eq!(lossless.encoder, "rust/deflate-png");
        assert!(lossless.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let raw = encode_display_with_ladder(
            &adapter,
            &img,
            DisplayCaptureOptions {
                compression: DisplayCompression::None,
                ..DisplayCaptureOptions::default()
            },
            false,
        );
        assert_eq!(raw.mime, "image/png");
        assert_eq!(raw.encoder, "rust/raw-png");
        assert!(raw.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn display_session_socket_and_crop_helpers_are_deterministic() {
        let proc_status = "Name:\ts2\nUmask:\t0022\nUid:\t1000\t1001\t1001\t1001\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_effective_uid_from_proc_status(proc_status), Some(1001));
        assert_eq!(parse_effective_uid_from_proc_status("Name:\ts2\n"), None);

        assert!(is_wayland_socket_name("wayland-0"));
        assert!(is_wayland_socket_name("wayland-1"));
        assert!(!is_wayland_socket_name("wayland-1-renderD128"));
        assert!(!is_wayland_socket_name("wayland-0.lock"));
        assert!(!is_wayland_socket_name("wayland-1.lock"));
        assert!(!is_wayland_socket_name("wayland-"));
        assert!(!is_wayland_socket_name("bus"));

        assert_eq!(parse_x11_socket_name("X0"), Some((0, ":0".to_owned())));
        assert_eq!(parse_x11_socket_name("X12"), Some((12, ":12".to_owned())));
        assert_eq!(parse_x11_socket_name("X0.lock"), None);
        assert_eq!(parse_x11_socket_name("X"), None);
        assert_eq!(parse_x11_socket_name("Xfoo"), None);

        // Pure-Rust RGB24 monitor cropping for multi-monitor Spectacle captures:
        // 4x2 image where left 2x2 is red (255,0,0) and right 2x2 is blue (0,0,255)
        let mut desktop = Vec::new();
        for _row in 0..2 {
            desktop.extend_from_slice(&[255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255]);
        }
        let right_crop = crop_rgb24(&desktop, 4, 2, 2, 0, 2, 2).unwrap();
        assert_eq!(right_crop, [0u8, 0, 255].repeat(4));
        assert!(crop_rgb24(&desktop, 4, 2, 3, 0, 2, 2).is_none());

        // Daemon-safe session environment injection (XDG_RUNTIME_DIR + DBUS_SESSION_BUS_ADDRESS).
        let injected = build_session_child_env(
            Some("wayland-0".into()),
            None,
            Some("/run/user/1000".into()),
            None,
            true,
            None,
        );
        assert_eq!(
            injected,
            vec![
                ("WAYLAND_DISPLAY", "wayland-0".to_owned()),
                ("XDG_RUNTIME_DIR", "/run/user/1000".to_owned()),
                (
                    "DBUS_SESSION_BUS_ADDRESS",
                    "unix:path=/run/user/1000/bus".to_owned()
                ),
            ]
        );
        // Existing DBUS_SESSION_BUS_ADDRESS is preserved (never overwritten).
        let preserved = build_session_child_env(
            None,
            Some(":0".into()),
            Some("/run/user/1000".into()),
            Some("unix:path=/custom/bus".into()),
            true,
            Some("unix:path=/tmp/dbus-ignored".into()),
        );
        assert_eq!(
            preserved,
            vec![
                ("DISPLAY", ":0".to_owned()),
                ("XDG_RUNTIME_DIR", "/run/user/1000".to_owned()),
            ]
        );
        // Non-systemd OpenRC fallback: no `/run/user/<uid>/bus`, propagate discovered `/tmp/dbus-*`.
        let alpine_openrc = build_session_child_env(
            Some("wayland-0".into()),
            Some(":0".into()),
            Some("/run/user/1000".into()),
            None,
            false,
            Some("unix:path=/tmp/dbus-test123,guid=abc".into()),
        );
        assert_eq!(
            alpine_openrc,
            vec![
                ("WAYLAND_DISPLAY", "wayland-0".to_owned()),
                ("DISPLAY", ":0".to_owned()),
                ("XDG_RUNTIME_DIR", "/run/user/1000".to_owned()),
                (
                    "DBUS_SESSION_BUS_ADDRESS",
                    "unix:path=/tmp/dbus-test123,guid=abc".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn parse_proc_environ_desktop_vars_extracts_alpine_plasma6_dbus_run_session() {
        let fixture = b"XDG_RUNTIME_DIR=/run/user/1000\0XDG_CURRENT_DESKTOP=KDE\0DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/dbus-test123,guid=abc\0DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0";
        let parsed = parse_proc_environ_desktop_vars(fixture);
        assert_eq!(
            parsed,
            DesktopProcEnv {
                dbus_session_bus_address: Some("unix:path=/tmp/dbus-test123,guid=abc".to_owned()),
                wayland_display: Some("wayland-0".to_owned()),
                display: Some(":0".to_owned()),
                xdg_runtime_dir: Some("/run/user/1000".to_owned()),
                xdg_current_desktop: Some("KDE".to_owned()),
            }
        );

        // Handles invalid UTF-8 noise, empty values, missing `=`, and unrelated vars gracefully.
        let noisy = b"HOME=/home/user\0BAD_BYTES=\xff\xfe\0MALFORMED_NO_EQ\0DISPLAY=\0DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/dbus-xyz,guid=123\0";
        let parsed_noisy = parse_proc_environ_desktop_vars(noisy);
        assert_eq!(
            parsed_noisy,
            DesktopProcEnv {
                dbus_session_bus_address: Some("unix:path=/tmp/dbus-xyz,guid=123".to_owned()),
                wayland_display: None,
                display: None,
                xdg_runtime_dir: None,
                xdg_current_desktop: None,
            }
        );

        assert_eq!(parse_proc_environ_desktop_vars(b""), DesktopProcEnv::default());

        // Desktop process matching covers both full names and Linux 15-char comm truncations.
        assert!(desktop_process_rank("cosmic-session").is_some());
        assert!(desktop_process_rank("cosmic-comp").is_some());
        assert!(desktop_process_rank("plasmashell").is_some());
        assert!(desktop_process_rank("kwin_wayland").is_some());
        assert!(desktop_process_rank("startplasma-wayland").is_some());
        assert!(desktop_process_rank("startplasma-way").is_some());
        assert!(desktop_process_rank("dbus-run-session").is_some());
        assert!(desktop_process_rank("dbus-run-sessio").is_some());
        assert!(desktop_process_rank("sshd").is_none());
        assert!(
            desktop_process_rank("plasmashell").unwrap()
                < desktop_process_rank("dbus-run-session").unwrap()
        );
    }

    #[test]
    fn probe_drm_display_power_classifies_sleeping_awake_and_disconnected_outputs() {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "s2-drm-dpms-test-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let drm = root.join("class").join("drm");

        // Bare card0 / renderD128 must be skipped cleanly.
        fs::create_dir_all(drm.join("card0")).unwrap();
        fs::create_dir_all(drm.join("renderD128")).unwrap();

        // Connected output in DPMS Off.
        let hdmi = drm.join("card0-HDMI-A-2");
        fs::create_dir_all(&hdmi).unwrap();
        fs::write(hdmi.join("status"), "connected\n").unwrap();
        fs::write(hdmi.join("dpms"), "Off\n").unwrap();

        // Disconnected output must be ignored even if dpms says Off/On.
        let vga = drm.join("card0-VGA-1");
        fs::create_dir_all(&vga).unwrap();
        fs::write(vga.join("status"), "disconnected\n").unwrap();
        fs::write(vga.join("dpms"), "On\n").unwrap();

        let sleeping = probe_drm_display_power(&root);
        assert_eq!(sleeping.connected_outputs, vec!["HDMI-A-2"]);
        assert!(sleeping.dpms_on.is_empty());
        assert_eq!(sleeping.dpms_sleeping, vec!["HDMI-A-2"]);
        assert!(sleeping.all_sleeping());
        assert_eq!(
            sleeping.sleep_hint().as_deref(),
            Some(
                "display output(s) [HDMI-A-2] are in DPMS Off/Standby power-save mode — compositor halted frame presentation; wake the display or disable idle screen-off"
            )
        );

        // `diagnose_display_capture_failure` enriches timeout errors with DPMS sleep hint.
        let enriched = diagnose_display_capture_failure(
            &root,
            "`cosmic-screenshot` timed out after 10000ms",
        );
        assert!(
            enriched.contains("`cosmic-screenshot` timed out after 10000ms"),
            "missing raw error: {enriched}"
        );
        assert!(
            enriched.contains("display output(s) [HDMI-A-2] are in DPMS Off/Standby power-save mode"),
            "missing DPMS hint: {enriched}"
        );

        // Session-lock helper & formatting.
        assert!(parse_locked_hint("yes\n"));
        assert!(parse_locked_hint("TRUE"));
        assert!(parse_locked_hint("1"));
        assert!(!parse_locked_hint("no\n"));
        assert!(!parse_locked_hint(""));
        let locked_diag = format_display_capture_diagnosis(&root, "capture timeout", true);
        assert!(locked_diag.contains("HDMI-A-2"));
        assert!(locked_diag.contains("graphical session is locked (LockedHint=yes)"));

        // Adding an awake connected output (DP-1 On) clears `all_sleeping()`.
        let dp1 = drm.join("card1-DP-1");
        fs::create_dir_all(&dp1).unwrap();
        fs::write(dp1.join("status"), "connected\n").unwrap();
        fs::write(dp1.join("dpms"), "On\n").unwrap();

        let mixed = probe_drm_display_power(&root);
        assert_eq!(mixed.connected_outputs, vec!["DP-1", "HDMI-A-2"]);
        assert_eq!(mixed.dpms_on, vec!["DP-1"]);
        assert_eq!(mixed.dpms_sleeping, vec!["HDMI-A-2"]);
        assert!(!mixed.all_sleeping());
        assert!(mixed.sleep_hint().is_none());

        let unchanged = format_display_capture_diagnosis(&root, "capture failed", false);
        assert_eq!(unchanged, "capture failed");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_virtual_display_runtimes_follows_native_first_priority() {
        let all = probe_virtual_display_runtimes(&["Xvfb", "sway", "cage", "weston"]);
        assert!(all.available);
        assert_eq!(all.backend, "linux/virtual-weston-headless");
        assert_eq!(all.detected_runtimes, vec!["weston", "cage", "sway", "Xvfb"]);
        assert!(all.reason.is_none());

        let cage = probe_virtual_display_runtimes(&["Xvfb", "cage", "sway"]);
        assert!(cage.available);
        assert_eq!(cage.backend, "linux/virtual-cage-headless");
        assert_eq!(cage.detected_runtimes, vec!["cage", "sway", "Xvfb"]);

        let sway = probe_virtual_display_runtimes(&["sway", "Xvfb"]);
        assert!(sway.available);
        assert_eq!(sway.backend, "linux/virtual-sway-headless");
        assert_eq!(sway.detected_runtimes, vec!["sway", "Xvfb"]);

        let xvfb = probe_virtual_display_runtimes(&["Xvfb"]);
        assert!(xvfb.available);
        assert_eq!(xvfb.backend, "linux/virtual-xvfb");
        assert_eq!(xvfb.detected_runtimes, vec!["Xvfb"]);

        let none = probe_virtual_display_runtimes(&["bash", "ffmpeg"]);
        assert!(!none.available);
        assert_eq!(none.backend, "linux/virtual-none");
        assert!(none.detected_runtimes.is_empty());
        assert!(none.reason.as_deref().unwrap_or("").contains("weston"));
    }
}
