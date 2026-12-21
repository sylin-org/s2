use crate::namespaces::{
    CachedProbe, CmdOutput, LinuxNamespaceProbe, capability_unavailable, command_in_path,
    non_empty_env, resolve_probe, run_cmd_capture_bounded_with_env,
};
use s2_engine::S2Error;
use s2_engine::display::{EncodedDisplayImage, RawDisplayImage, resize_rgb_aspect, rgb_to_gray};
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayMonitorRecord};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MONITOR_QUERY_TIMEOUT: Duration = Duration::from_secs(3);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
const PORTAL_RESPONSE_TIMEOUT: Duration = Duration::from_secs(6);
const ENCODE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MONITOR_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound for raw RGB24 / PPM P6 frame stdout (128 MiB handles up to 8K captures cleanly).
const MAX_CAPTURE_BYTES: usize = 128 * 1024 * 1024;
/// Upper bound for encoded JPEG output captured from external Linux encoders.
const MAX_ENCODED_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_JPEG_QUALITY: u8 = 80;

// ============================================================================
// SESSION & BACKEND DETECTION
// ============================================================================

/// Parses the effective UID (second column of `Uid:`) from Linux `/proc/self/status` text.
#[cfg(any(unix, test))]
fn parse_effective_uid_from_proc_status(status: &str) -> Option<u32> {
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

/// Returns `true` when `name` looks like a Wayland display socket (`wayland-*`), excluding `.lock` files.
#[cfg(any(target_os = "linux", test))]
fn is_wayland_socket_name(name: &str) -> bool {
    name.starts_with("wayland-") && name.len() > "wayland-".len() && !name.ends_with(".lock")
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

#[cfg(target_os = "linux")]
fn current_effective_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;

    if let Ok(status) = std::fs::read_to_string("/proc/self/status")
        && let Some(uid) = parse_effective_uid_from_proc_status(&status)
    {
        return Some(uid);
    }
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

#[cfg(target_os = "linux")]
fn find_active_wayland_socket(runtime_dir: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    let read_dir = std::fs::read_dir(runtime_dir).ok()?;
    let mut candidates: Vec<(u32, String, PathBuf)> = Vec::new();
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
        let sort_key = name
            .strip_prefix("wayland-")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        candidates.push((sort_key, name.to_owned(), path));
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, name, path) in &candidates {
        if UnixStream::connect(path).is_ok() {
            return Some(name.clone());
        }
    }
    None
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

    if wayland_display.is_none() && x11_display.is_none() {
        if let Some(ref runtime_dir) = xdg_runtime_dir {
            wayland_display = find_active_wayland_socket(std::path::Path::new(runtime_dir));
        }
        if wayland_display.is_none() {
            x11_display = find_active_x11_display(std::path::Path::new("/tmp/.X11-unix"));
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
) -> Vec<(&'static str, String)> {
    let mut envs = Vec::with_capacity(4);
    if let Some(w) = wayland {
        envs.push(("WAYLAND_DISPLAY", w));
    }
    if let Some(d) = x11 {
        envs.push(("DISPLAY", d));
    }
    if let Some(rt) = runtime_dir {
        let dbus =
            (existing_dbus.is_none() && has_bus_socket).then(|| format!("unix:path={rt}/bus"));
        envs.push(("XDG_RUNTIME_DIR", rt));
        if let Some(addr) = dbus {
            envs.push(("DBUS_SESSION_BUS_ADDRESS", addr));
        }
    }
    envs
}

pub(crate) fn display_child_env() -> Vec<(&'static str, String)> {
    let (wayland, x11, runtime_dir) = detect_display_env();
    let existing_dbus = non_empty_env("DBUS_SESSION_BUS_ADDRESS");
    #[cfg(target_os = "linux")]
    let has_bus_socket = runtime_dir
        .as_deref()
        .is_some_and(|rt| std::path::Path::new(rt).join("bus").exists());
    #[cfg(not(target_os = "linux"))]
    let has_bus_socket = false;
    build_session_child_env(wayland, x11, runtime_dir, existing_dbus, has_bus_socket)
}

fn run_display_cmd(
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

/// Returns the advertised `system.display.*` backend label for `probe`, or `None` on headless hosts.
pub fn display_backend_for_probe(probe: &LinuxNamespaceProbe) -> Option<&'static str> {
    if !probe.graphical {
        None
    } else if probe.wayland {
        Some("linux/wayland")
    } else {
        Some("linux/x11")
    }
}

// ============================================================================
// DETERMINISTIC MONITOR ORDERING & RESOLUTION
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
            domain: "system.display.monitors".into(),
            id: raw_key.to_owned(),
        })
}

fn sanitize_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        (raw * 1000.0).round() / 1000.0
    } else {
        1.0
    }
}

fn sanitize_refresh_hz(raw: f64) -> u32 {
    if raw.is_finite() && raw > 0.0 {
        raw.round() as u32
    } else {
        0
    }
}

// ============================================================================
// PURE-RUST MONITOR PARSERS (KSCREEN-DOCTOR / HYPRCTL / WLR-RANDR / XRANDR)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum KScreenModeId {
    Str(String),
    Int(i64),
    Uint(u64),
}

impl KScreenModeId {
    fn as_key(&self) -> String {
        match self {
            Self::Str(s) => s.trim().to_owned(),
            Self::Int(n) => n.to_string(),
            Self::Uint(n) => n.to_string(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct KScreenPos {
    #[serde(default)]
    x: i32,
    #[serde(default)]
    y: i32,
}

#[derive(Debug, Default, Deserialize)]
struct KScreenSize {
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
}

#[derive(Debug, Deserialize)]
struct KScreenMode {
    #[serde(default)]
    id: Option<KScreenModeId>,
    #[serde(rename = "refreshRate", default)]
    refresh_rate: f64,
    #[serde(default)]
    size: Option<KScreenSize>,
}

#[derive(Debug, Default, Deserialize)]
struct KScreenMetadata {
    #[serde(default)]
    fullname: Option<String>,
}

#[derive(Debug, Deserialize)]
struct KScreenOutput {
    #[serde(default)]
    name: String,
    #[serde(default)]
    connected: bool,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    priority: u32,
    #[serde(default)]
    pos: KScreenPos,
    #[serde(default)]
    size: Option<KScreenSize>,
    #[serde(default = "default_hypr_scale")]
    scale: f64,
    #[serde(rename = "currentModeId", default)]
    current_mode_id: Option<KScreenModeId>,
    #[serde(default)]
    modes: Vec<KScreenMode>,
    #[serde(default)]
    metadata: Option<KScreenMetadata>,
}

#[derive(Debug, Deserialize)]
struct KScreenDoctorOutput {
    #[serde(default)]
    outputs: Vec<KScreenOutput>,
}

/// Parses JSON output from KDE Plasma 6 `kscreen-doctor -j` into deterministic [`DisplayMonitorRecord`]s.
pub fn parse_kscreen_doctor_json(raw: &str) -> Result<Vec<DisplayMonitorRecord>, String> {
    let parsed: KScreenDoctorOutput = serde_json::from_str(raw)
        .map_err(|e| format!("failed to parse kscreen-doctor JSON: {e}"))?;

    let mut monitors = Vec::with_capacity(parsed.outputs.len());
    for entry in parsed.outputs {
        if !entry.connected || !entry.enabled {
            continue;
        }
        let native_id = entry.name.trim().to_owned();
        if native_id.is_empty() {
            continue;
        }

        let current_mode_key = entry.current_mode_id.as_ref().map(KScreenModeId::as_key);
        let active_mode = current_mode_key.as_deref().and_then(|target_id| {
            entry.modes.iter().find(|mode| {
                mode.id
                    .as_ref()
                    .map(KScreenModeId::as_key)
                    .as_deref()
                    == Some(target_id)
            })
        });

        let (width, height) = match entry.size {
            Some(sz) if sz.width == 0 => continue,
            Some(sz) => (sz.width, sz.height),
            None => match active_mode.and_then(|m| m.size.as_ref()) {
                Some(sz) => (sz.width, sz.height),
                None => continue,
            },
        };
        if width == 0 || height == 0 {
            continue;
        }

        let name = entry
            .metadata
            .as_ref()
            .and_then(|meta| meta.fullname.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| native_id.clone());

        let refresh_hz = active_mode
            .map(|m| sanitize_refresh_hz(m.refresh_rate))
            .unwrap_or(0);
        let scale = sanitize_scale(entry.scale).max(1.0);

        monitors.push(DisplayMonitorRecord {
            id: String::new(),
            native_id,
            name,
            width,
            height,
            x: entry.pos.x,
            y: entry.pos.y,
            refresh_hz,
            scale,
            primary: entry.priority == 1,
        });
    }

    Ok(finalize_monitors(monitors))
}

fn default_hypr_scale() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
struct HyprctlMonitorEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    make: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    x: i32,
    #[serde(default)]
    y: i32,
    #[serde(rename = "refreshRate", default)]
    refresh_rate: f64,
    #[serde(default = "default_hypr_scale")]
    scale: f64,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    disabled: bool,
}

/// Parses JSON output from `hyprctl monitors -j` into deterministic [`DisplayMonitorRecord`]s.
pub fn parse_hyprctl_monitors_json(raw: &str) -> Result<Vec<DisplayMonitorRecord>, String> {
    let entries: Vec<HyprctlMonitorEntry> =
        serde_json::from_str(raw).map_err(|e| format!("failed to parse hyprctl monitors JSON: {e}"))?;

    let mut monitors = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.disabled || entry.width == 0 || entry.height == 0 {
            continue;
        }
        let native_id = entry.name.trim().to_owned();
        if native_id.is_empty() {
            continue;
        }
        let desc = entry.description.trim();
        let make = entry.make.trim();
        let model = entry.model.trim();
        let name = if !desc.is_empty() {
            desc.to_owned()
        } else if !make.is_empty() && !model.is_empty() {
            format!("{make} {model}")
        } else if !model.is_empty() {
            model.to_owned()
        } else {
            native_id.clone()
        };

        monitors.push(DisplayMonitorRecord {
            id: String::new(),
            native_id,
            name,
            width: entry.width,
            height: entry.height,
            x: entry.x,
            y: entry.y,
            refresh_hz: sanitize_refresh_hz(entry.refresh_rate),
            scale: sanitize_scale(entry.scale),
            primary: entry.focused,
        });
    }

    Ok(finalize_monitors(monitors))
}

#[derive(Default)]
struct PendingWlrMonitor {
    native_id: String,
    header_desc: String,
    make: String,
    model: String,
    enabled: bool,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    refresh_hz: u32,
    scale: f64,
}

impl PendingWlrMonitor {
    fn new(native_id: String, header_desc: String) -> Self {
        Self {
            native_id,
            header_desc,
            enabled: true,
            scale: 1.0,
            ..Self::default()
        }
    }

    fn into_record(self) -> Option<DisplayMonitorRecord> {
        if !self.enabled || self.native_id.is_empty() || self.width == 0 || self.height == 0 {
            return None;
        }
        let name = if !self.header_desc.is_empty() {
            self.header_desc
        } else if !self.make.is_empty() && !self.model.is_empty() {
            format!("{} {}", self.make, self.model)
        } else if !self.model.is_empty() {
            self.model
        } else {
            self.native_id.clone()
        };
        Some(DisplayMonitorRecord {
            id: String::new(),
            native_id: self.native_id,
            name,
            width: self.width,
            height: self.height,
            x: self.x,
            y: self.y,
            refresh_hz: self.refresh_hz,
            scale: sanitize_scale(self.scale),
            primary: false,
        })
    }
}

fn parse_wlr_mode_line(line: &str) -> Option<(u32, u32, u32)> {
    let (before_paren, paren_part) = line.split_once('(')?;
    let has_current = paren_part
        .trim_end_matches(')')
        .split([',', ' ', '\t'])
        .any(|flag| flag.eq_ignore_ascii_case("current"));
    if !has_current {
        return None;
    }

    let tokens: Vec<&str> = before_paren.split_whitespace().collect();
    let res_tok = tokens.first()?;
    let (w_str, h_str) = res_tok.split_once('x')?;
    let width: u32 = w_str.parse().ok()?;
    let height: u32 = h_str.parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }

    let mut refresh_hz = 0u32;
    for pair in tokens.windows(2) {
        if pair[1].trim_end_matches(',').eq_ignore_ascii_case("Hz")
            && let Ok(hz) = pair[0].trim_end_matches(',').parse::<f64>()
        {
            refresh_hz = sanitize_refresh_hz(hz);
            break;
        }
    }

    Some((width, height, refresh_hz))
}

/// Parses text output from `wlr-randr` (wlroots / Sway / Wayland compositors).
pub fn parse_wlr_randr_output(stdout: &str) -> Vec<DisplayMonitorRecord> {
    let mut monitors = Vec::new();
    let mut current: Option<PendingWlrMonitor> = None;

    for raw_line in stdout.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        let is_indented = raw_line.starts_with([' ', '\t']);
        if !is_indented {
            if let Some(prev) = current.take()
                && let Some(rec) = prev.into_record()
            {
                monitors.push(rec);
            }

            let trimmed = raw_line.trim();
            let (native_id, rest) = match trimmed.split_once(char::is_whitespace) {
                Some((id, tail)) => (id.trim(), tail.trim()),
                None => (trimmed, ""),
            };
            if !native_id.is_empty() {
                let header_desc = rest.trim_matches('"').trim().to_owned();
                current = Some(PendingWlrMonitor::new(native_id.to_owned(), header_desc));
            }
            continue;
        }

        let Some(mon) = current.as_mut() else {
            continue;
        };
        let trimmed = raw_line.trim();
        if let Some(val) = trimmed.strip_prefix("Enabled:") {
            let v = val.trim().to_ascii_lowercase();
            mon.enabled = matches!(v.as_str(), "yes" | "true" | "1");
        } else if let Some(val) = trimmed.strip_prefix("Make:") {
            mon.make = val.trim().to_owned();
        } else if let Some(val) = trimmed.strip_prefix("Model:") {
            mon.model = val.trim().to_owned();
        } else if let Some(val) = trimmed.strip_prefix("Position:") {
            if let Some((xs, ys)) = val.trim().split_once(',')
                && let (Ok(x), Ok(y)) = (xs.trim().parse::<i32>(), ys.trim().parse::<i32>())
            {
                mon.x = x;
                mon.y = y;
            }
        } else if let Some(val) = trimmed.strip_prefix("Scale:") {
            if let Ok(scale) = val.trim().parse::<f64>() {
                mon.scale = scale;
            }
        } else if let Some((w, h, hz)) = parse_wlr_mode_line(trimmed) {
            mon.width = w;
            mon.height = h;
            mon.refresh_hz = hz;
        }
    }

    if let Some(prev) = current.take()
        && let Some(rec) = prev.into_record()
    {
        monitors.push(rec);
    }

    finalize_monitors(monitors)
}

/// Parses an X11 `xrandr` geometry token like `2560x1440+0+0` or `1920x1080-1920+180`.
fn parse_xrandr_geometry(token: &str) -> Option<(u32, u32, i32, i32)> {
    let (w_str, rest) = token.split_once('x')?;
    let width: u32 = w_str.parse().ok()?;
    let x_pos = rest.find(['+', '-'])?;
    let height: u32 = rest[..x_pos].parse().ok()?;
    let after_x_sign = &rest[x_pos + 1..];
    let y_rel = after_x_sign.find(['+', '-'])?;
    let y_pos = x_pos + 1 + y_rel;
    let x: i32 = rest[x_pos..y_pos].parse().ok()?;
    let y: i32 = rest[y_pos..].parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height, x, y))
}

fn parse_xrandr_active_refresh(line: &str) -> Option<u32> {
    let mut tokens = line.split_whitespace();
    let _mode_label = tokens.next()?;
    let mut prev: Option<&str> = None;
    for tok in tokens {
        if tok.contains('*') {
            let cleaned = tok.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
            if !cleaned.is_empty()
                && let Ok(hz) = cleaned.parse::<f64>()
                && hz.is_finite()
                && hz > 0.0
            {
                return Some(hz.round() as u32);
            }
            if let Some(p) = prev {
                let cleaned_prev = p.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
                if let Ok(hz) = cleaned_prev.parse::<f64>()
                    && hz.is_finite()
                    && hz > 0.0
                {
                    return Some(hz.round() as u32);
                }
            }
        }
        prev = Some(tok);
    }
    None
}

/// Parses text output from `xrandr --query` into deterministic [`DisplayMonitorRecord`]s.
pub fn parse_xrandr_output(stdout: &str) -> Vec<DisplayMonitorRecord> {
    let mut monitors = Vec::new();
    let mut current: Option<DisplayMonitorRecord> = None;

    for raw_line in stdout.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        let is_indented = raw_line.starts_with([' ', '\t']);
        if !is_indented {
            if let Some(prev) = current.take() {
                monitors.push(prev);
            }

            let trimmed = raw_line.trim();
            if trimmed.starts_with("Screen ") {
                continue;
            }

            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            if tokens.len() < 2 || tokens[1] != "connected" {
                continue;
            }

            let native_id = tokens[0].to_owned();
            let mut primary = false;
            let mut geom: Option<(u32, u32, i32, i32)> = None;
            for &tok in &tokens[2..] {
                if tok == "primary" {
                    primary = true;
                } else if geom.is_none()
                    && let Some(parsed) = parse_xrandr_geometry(tok)
                {
                    geom = Some(parsed);
                }
            }

            if let Some((width, height, x, y)) = geom {
                current = Some(DisplayMonitorRecord {
                    id: String::new(),
                    name: native_id.clone(),
                    native_id,
                    width,
                    height,
                    x,
                    y,
                    refresh_hz: 0,
                    scale: 1.0,
                    primary,
                });
            }
            continue;
        }

        if let Some(mon) = current.as_mut()
            && mon.refresh_hz == 0
            && let Some(hz) = parse_xrandr_active_refresh(raw_line)
        {
            mon.refresh_hz = hz;
        }
    }

    if let Some(prev) = current.take() {
        monitors.push(prev);
    }

    finalize_monitors(monitors)
}

// ============================================================================
// PURE-RUST GVARIANT TEXT PARSER (GNOME MUTTER DISPLAYCONFIG & XDG PORTAL)
// ============================================================================

const MAX_GVARIANT_DEPTH: usize = 64;

#[derive(Debug, Clone)]
enum GVariant {
    Str(String),
    Bool(bool),
    Num(f64),
    Null,
    Tuple(Vec<GVariant>),
    Array(Vec<GVariant>),
    Dict(Vec<(GVariant, GVariant)>),
    Variant(Box<GVariant>),
}

impl GVariant {
    fn unwrap_variant(&self) -> &Self {
        match self {
            Self::Variant(inner) => inner.unwrap_variant(),
            other => other,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self.unwrap_variant() {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self.unwrap_variant() {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }

    fn as_i32(&self) -> Option<i32> {
        self.as_f64()
            .filter(|v| v.is_finite() && *v >= f64::from(i32::MIN) && *v <= f64::from(i32::MAX))
            .map(|v| v.trunc() as i32)
    }

    fn as_u32(&self) -> Option<u32> {
        self.as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0 && *v <= f64::from(u32::MAX))
            .map(|v| v.trunc() as u32)
    }

    fn as_tuple(&self) -> Option<&[GVariant]> {
        match self.unwrap_variant() {
            Self::Tuple(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[GVariant]> {
        match self.unwrap_variant() {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    fn dict_get(&self, key: &str) -> Option<&GVariant> {
        match self.unwrap_variant() {
            Self::Dict(entries) => entries
                .iter()
                .find(|(k, _)| k.as_str() == Some(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }
}

struct GVariantParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> GVariantParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_type_annotation(&mut self, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        let Some(b) = self.peek() else {
            return false;
        };
        match b {
            b'a' | b'm' => {
                self.pos += 1;
                self.skip_type_annotation(depth - 1)
            }
            b'(' => {
                self.pos += 1;
                while let Some(next) = self.peek() {
                    if next == b')' {
                        self.pos += 1;
                        return true;
                    }
                    if !self.skip_type_annotation(depth - 1) {
                        return false;
                    }
                }
                false
            }
            b'{' => {
                self.pos += 1;
                if !self.skip_type_annotation(depth - 1) || !self.skip_type_annotation(depth - 1) {
                    return false;
                }
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    true
                } else {
                    false
                }
            }
            b'b' | b'y' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'h' | b'd' | b's' | b'o'
            | b'g' | b'v' | b'*' | b'?' | b'r' => {
                self.pos += 1;
                true
            }
            _ => false,
        }
    }

    fn parse_value(&mut self, depth: usize) -> Option<GVariant> {
        if depth == 0 {
            return None;
        }
        self.skip_ws();
        if self.peek() == Some(b'@') {
            self.pos += 1;
            if !self.skip_type_annotation(depth - 1) {
                return None;
            }
            self.skip_ws();
        }
        match self.peek()? {
            b'(' => self.parse_tuple(depth - 1),
            b'[' => self.parse_array(depth - 1),
            b'{' => self.parse_dict(depth - 1),
            b'<' => {
                self.pos += 1;
                let inner = self.parse_value(depth - 1)?;
                self.skip_ws();
                if self.peek() != Some(b'>') {
                    return None;
                }
                self.pos += 1;
                Some(GVariant::Variant(Box::new(inner)))
            }
            b'\'' | b'"' => self.parse_string().map(GVariant::Str),
            b'-' | b'+' | b'0'..=b'9' => self.parse_number().map(GVariant::Num),
            b'a'..=b'z' | b'A'..=b'Z' => self.parse_keyword_or_typed(depth - 1),
            _ => None,
        }
    }

    fn parse_tuple(&mut self, depth: usize) -> Option<GVariant> {
        self.pos += 1; // '('
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b')') {
            self.pos += 1;
            return Some(GVariant::Tuple(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b')') {
                        self.pos += 1;
                        return Some(GVariant::Tuple(items));
                    }
                }
                b')' => {
                    self.pos += 1;
                    return Some(GVariant::Tuple(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<GVariant> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(GVariant::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        return Some(GVariant::Array(items));
                    }
                }
                b']' => {
                    self.pos += 1;
                    return Some(GVariant::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_dict(&mut self, depth: usize) -> Option<GVariant> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(GVariant::Dict(entries));
        }
        loop {
            let key = self.parse_value(depth)?;
            self.skip_ws();
            match self.peek()? {
                b':' => {
                    self.pos += 1;
                    let val = self.parse_value(depth)?;
                    entries.push((key, val));
                    self.skip_ws();
                    match self.peek()? {
                        b',' => {
                            self.pos += 1;
                            self.skip_ws();
                            if self.peek() == Some(b'}') {
                                self.pos += 1;
                                return Some(GVariant::Dict(entries));
                            }
                        }
                        b'}' => {
                            self.pos += 1;
                            return Some(GVariant::Dict(entries));
                        }
                        _ => return None,
                    }
                }
                // Standalone GVariant dict-entry `{k, v}`
                b',' => {
                    self.pos += 1;
                    let val = self.parse_value(depth)?;
                    entries.push((key, val));
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        self.pos += 1;
                        return Some(GVariant::Dict(entries));
                    }
                    return None;
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        if quote != b'\'' && quote != b'"' {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        let mut chars = self.input[self.pos..].chars();
        while let Some(ch) = chars.next() {
            self.pos += ch.len_utf8();
            if ch == quote as char {
                return Some(out);
            }
            if ch == '\\' {
                let esc = chars.next()?;
                self.pos += esc.len_utf8();
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '\'' => out.push('\''),
                    '"' => out.push('"'),
                    other => out.push(other),
                }
            } else {
                out.push(ch);
            }
        }
        None
    }

    fn parse_number(&mut self) -> Option<f64> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        if self.input[self.pos..].starts_with("inf") {
            self.pos += 3;
            return Some(if self.bytes[start] == b'-' {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            });
        }
        if self.input[self.pos..].starts_with("0x") || self.input[self.pos..].starts_with("0X") {
            let neg = self.bytes[start] == b'-';
            self.pos += 2;
            let hex_start = self.pos;
            while self
                .peek()
                .is_some_and(|b| b.is_ascii_hexdigit())
            {
                self.pos += 1;
            }
            if self.pos == hex_start {
                return None;
            }
            let val = u64::from_str_radix(&self.input[hex_start..self.pos], 16).ok()? as f64;
            return Some(if neg { -val } else { val });
        }
        let mut saw_digit = false;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            saw_digit = true;
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                saw_digit = true;
                self.pos += 1;
            }
        }
        if !saw_digit {
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return None;
            }
        }
        self.input[start..self.pos].parse::<f64>().ok()
    }

    fn parse_keyword_or_typed(&mut self, depth: usize) -> Option<GVariant> {
        // GVariant bytestring literal `b'...'` or `b"..."`
        if self.peek() == Some(b'b')
            && matches!(self.bytes.get(self.pos + 1), Some(b'\'' | b'"'))
        {
            self.pos += 1;
            return self.parse_string().map(GVariant::Str);
        }
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            self.pos += 1;
        }
        let word = &self.input[start..self.pos];
        match word {
            "true" => Some(GVariant::Bool(true)),
            "false" => Some(GVariant::Bool(false)),
            "nothing" => Some(GVariant::Null),
            "inf" => Some(GVariant::Num(f64::INFINITY)),
            "nan" => Some(GVariant::Num(f64::NAN)),
            "just" | "uint32" | "int32" | "uint16" | "int16" | "uint64" | "int64" | "byte"
            | "double" | "boolean" | "string" | "objectpath" | "signature" | "handle" => {
                self.parse_value(depth)
            }
            _ => None,
        }
    }
}

fn parse_gvariant(raw: &str) -> Option<GVariant> {
    GVariantParser::new(raw).parse_value(MAX_GVARIANT_DEPTH)
}

/// Parses `gdbus call --session --dest org.gnome.Mutter.DisplayConfig --object-path /org/gnome/Mutter/DisplayConfig --method org.gnome.Mutter.DisplayConfig.GetCurrentState`
/// output into deterministic [`DisplayMonitorRecord`]s.
pub fn parse_mutter_display_config(raw: &str) -> Vec<DisplayMonitorRecord> {
    let Some(root) = parse_gvariant(raw) else {
        return Vec::new();
    };
    let Some(top) = root.as_tuple() else {
        return Vec::new();
    };
    if top.len() < 3 {
        return Vec::new();
    }
    let Some(monitors_arr) = top[1].as_array() else {
        return Vec::new();
    };
    let logical_arr = top[2].as_array().unwrap_or(&[]);

    // Map connector name -> (x, y, scale, primary) from logical monitor entries.
    let mut layout_map: HashMap<String, (i32, i32, f64, bool)> = HashMap::new();
    for lm in logical_arr {
        let Some(lm_tuple) = lm.as_tuple() else {
            continue;
        };
        if lm_tuple.len() < 6 {
            continue;
        }
        let x = lm_tuple[0].as_i32().unwrap_or(0);
        let y = lm_tuple[1].as_i32().unwrap_or(0);
        let scale = lm_tuple[2].as_f64().map(sanitize_scale).unwrap_or(1.0);
        let primary = lm_tuple[4].as_bool().unwrap_or(false);
        if let Some(lm_specs) = lm_tuple[5].as_array() {
            for spec in lm_specs {
                if let Some(spec_tuple) = spec.as_tuple()
                    && let Some(connector) = spec_tuple.first().and_then(GVariant::as_str)
                {
                    let conn = connector.trim();
                    if !conn.is_empty() {
                        layout_map.insert(conn.to_owned(), (x, y, scale, primary));
                    }
                }
            }
        }
    }

    let mut monitors = Vec::with_capacity(monitors_arr.len());
    for entry in monitors_arr {
        let Some(mon_tuple) = entry.as_tuple() else {
            continue;
        };
        if mon_tuple.len() < 3 {
            continue;
        }
        let Some(spec_tuple) = mon_tuple[0].as_tuple() else {
            continue;
        };
        let Some(connector) = spec_tuple
            .first()
            .and_then(GVariant::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let vendor = spec_tuple
            .get(1)
            .and_then(GVariant::as_str)
            .map(str::trim)
            .unwrap_or("");
        let product = spec_tuple
            .get(2)
            .and_then(GVariant::as_str)
            .map(str::trim)
            .unwrap_or("");

        // Locate the active mode whose properties dict contains `'is-current': <true>`.
        let Some(modes_arr) = mon_tuple[1].as_array() else {
            continue;
        };
        let active_mode = modes_arr.iter().find_map(|mode| {
            let mode_tuple = mode.as_tuple()?;
            let props = mode_tuple.get(6)?;
            let is_current = props.dict_get("is-current").and_then(GVariant::as_bool)?;
            if !is_current {
                return None;
            }
            let width = mode_tuple.get(1)?.as_u32()?;
            let height = mode_tuple.get(2)?.as_u32()?;
            if width == 0 || height == 0 {
                return None;
            }
            let refresh_hz = mode_tuple
                .get(3)
                .and_then(GVariant::as_f64)
                .map(sanitize_refresh_hz)
                .unwrap_or(0);
            Some((width, height, refresh_hz))
        });

        let Some((width, height, refresh_hz)) = active_mode else {
            continue;
        };

        let display_name = mon_tuple[2]
            .dict_get("display-name")
            .and_then(GVariant::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let name = if let Some(dn) = display_name {
            dn.to_owned()
        } else if !vendor.is_empty() && !product.is_empty() {
            format!("{vendor} {product}")
        } else if !product.is_empty() {
            product.to_owned()
        } else if !vendor.is_empty() {
            vendor.to_owned()
        } else {
            connector.to_owned()
        };

        let (x, y, scale, primary) = layout_map
            .get(connector)
            .copied()
            .unwrap_or((0, 0, 1.0, false));

        monitors.push(DisplayMonitorRecord {
            id: String::new(),
            native_id: connector.to_owned(),
            name,
            width,
            height,
            x,
            y,
            refresh_hz,
            scale,
            primary,
        });
    }

    finalize_monitors(monitors)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_uri_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn decode_file_uri(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let raw_path = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))?;
    if raw_path.is_empty() {
        return None;
    }
    Some(percent_decode_uri_path(raw_path))
}

/// Extracts and percent-decodes the local filesystem path from an `xdg-desktop-portal`
/// `org.freedesktop.portal.Request.Response` line emitted by `gdbus monitor`.
///
/// Returns `None` for non-`Response` lines, non-zero portal response codes (cancelled/error),
/// missing `'uri'` entries, or non-`file://` URIs.
pub fn parse_portal_screenshot_uri(line: &str) -> Option<String> {
    let (_, after_resp) = line.split_once("Response")?;
    let tuple_start = after_resp.find('(')?;
    let payload = parse_gvariant(&after_resp[tuple_start..])?;
    let top = payload.as_tuple()?;
    if top.len() < 2 {
        return None;
    }
    // Portal Response status: 0 = Success, 1 = Cancelled, 2 = Other failure.
    if top[0].as_u32()? != 0 {
        return None;
    }
    let uri = top[1].dict_get("uri")?.as_str()?;
    decode_file_uri(uri)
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

// ============================================================================
// PURE COMMAND ARGUMENT BUILDERS & IMAGE FINALIZATION
// ============================================================================

/// Builds `grim` arguments for Wayland PPM P6 stdout capture.
pub fn build_grim_args(monitor: Option<&DisplayMonitorRecord>) -> Vec<String> {
    let mut args = vec!["-t".to_owned(), "ppm".to_owned()];
    if let Some(mon) = monitor {
        args.push("-o".to_owned());
        args.push(mon.native_id.clone());
    }
    args.push("-".to_owned());
    args
}

/// Builds KDE Plasma `spectacle` arguments for headless background fullscreen capture to `output_path`.
pub fn build_spectacle_capture_args(output_path: &str) -> Vec<String> {
    vec![
        "-b".to_owned(),
        "-n".to_owned(),
        "-f".to_owned(),
        "-o".to_owned(),
        output_path.to_owned(),
    ]
}

/// Builds ImageMagick `import` arguments for X11 PPM P6 stdout capture.
pub fn build_imagemagick_import_args(monitor: Option<&DisplayMonitorRecord>) -> Vec<String> {
    let mut args = vec!["-window".to_owned(), "root".to_owned()];
    if let Some(mon) = monitor {
        args.push("-crop".to_owned());
        args.push(format!("{}x{}{:+}{:+}", mon.width, mon.height, mon.x, mon.y));
    }
    args.push("ppm:-".to_owned());
    args
}

/// Builds `ffmpeg` X11 `x11grab` arguments.
///
/// Returns `(args, is_raw_rgb24)`:
/// - When `monitor` is `Some`, captures direct raw RGB24 (`-f rawvideo -pix_fmt rgb24 -`) using
///   known monitor geometry (`is_raw_rgb24 == true`).
/// - When `monitor` is `None`, captures PPM (`-f image2pipe -vcodec ppm -`) so dimensions are
///   self-described (`is_raw_rgb24 == false`).
pub fn build_ffmpeg_x11grab_args(
    display: &str,
    monitor: Option<&DisplayMonitorRecord>,
) -> (Vec<String>, bool) {
    let disp = if display.trim().is_empty() {
        ":0.0"
    } else {
        display.trim()
    };

    if let Some(mon) = monitor {
        let args = vec![
            "-loglevel".to_owned(),
            "error".to_owned(),
            "-f".to_owned(),
            "x11grab".to_owned(),
            "-video_size".to_owned(),
            format!("{}x{}", mon.width, mon.height),
            "-i".to_owned(),
            format!("{disp}+{},{}", mon.x, mon.y),
            "-frames:v".to_owned(),
            "1".to_owned(),
            "-f".to_owned(),
            "rawvideo".to_owned(),
            "-pix_fmt".to_owned(),
            "rgb24".to_owned(),
            "-".to_owned(),
        ];
        (args, true)
    } else {
        let args = vec![
            "-loglevel".to_owned(),
            "error".to_owned(),
            "-f".to_owned(),
            "x11grab".to_owned(),
            "-i".to_owned(),
            disp.to_owned(),
            "-frames:v".to_owned(),
            "1".to_owned(),
            "-f".to_owned(),
            "image2pipe".to_owned(),
            "-vcodec".to_owned(),
            "ppm".to_owned(),
            "-".to_owned(),
        ];
        (args, false)
    }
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
// ADAPTER ENTRYPOINTS (LIVE LINUX + PROBE-GATED HEADLESS DEGRADATION)
// ============================================================================

fn enumerate_monitors_with_probe(probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
    if !probe.graphical {
        return Vec::new();
    }

    if probe.wayland {
        if command_in_path("hyprctl")
            && let Ok(out) = run_display_cmd(
                "hyprctl",
                &["monitors", "-j"],
                MONITOR_QUERY_TIMEOUT,
                MAX_MONITOR_TEXT_BYTES,
            )
            && out.success
            && let Ok(text) = std::str::from_utf8(&out.stdout)
            && let Ok(mons) = parse_hyprctl_monitors_json(text)
            && !mons.is_empty()
        {
            return mons;
        }

        if command_in_path("kscreen-doctor")
            && let Ok(out) = run_display_cmd(
                "kscreen-doctor",
                &["-j"],
                MONITOR_QUERY_TIMEOUT,
                MAX_MONITOR_TEXT_BYTES,
            )
            && out.success
            && let Ok(text) = std::str::from_utf8(&out.stdout)
            && let Ok(mons) = parse_kscreen_doctor_json(text)
            && !mons.is_empty()
        {
            return mons;
        }

        if command_in_path("wlr-randr")
            && let Ok(out) = run_display_cmd(
                "wlr-randr",
                &[],
                MONITOR_QUERY_TIMEOUT,
                MAX_MONITOR_TEXT_BYTES,
            )
            && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let mons = parse_wlr_randr_output(&text);
            if !mons.is_empty() {
                return mons;
            }
        }

        // GNOME Mutter DisplayConfig D-Bus query (GNOME / Fedora Silverblue / Bluefin Wayland).
        if command_in_path("gdbus")
            && let Ok(out) = run_display_cmd(
                "gdbus",
                &[
                    "call",
                    "--session",
                    "--dest",
                    "org.gnome.Mutter.DisplayConfig",
                    "--object-path",
                    "/org/gnome/Mutter/DisplayConfig",
                    "--method",
                    "org.gnome.Mutter.DisplayConfig.GetCurrentState",
                ],
                MONITOR_QUERY_TIMEOUT,
                MAX_MONITOR_TEXT_BYTES,
            )
            && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let mons = parse_mutter_display_config(&text);
            if !mons.is_empty() {
                return mons;
            }
        }

        // XWayland fallback when Wayland compositor exposes displays via xrandr.
        if probe.x11
            && command_in_path("xrandr")
            && let Ok(out) = run_display_cmd(
                "xrandr",
                &["--query"],
                MONITOR_QUERY_TIMEOUT,
                MAX_MONITOR_TEXT_BYTES,
            )
            && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let mons = parse_xrandr_output(&text);
            if !mons.is_empty() {
                return mons;
            }
        }

        return Vec::new();
    }

    // X11 session
    if probe.x11
        && command_in_path("xrandr")
        && let Ok(out) = run_display_cmd(
            "xrandr",
            &["--query"],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        )
        && out.success
    {
        let text = String::from_utf8_lossy(&out.stdout);
        let mons = parse_xrandr_output(&text);
        if !mons.is_empty() {
            return mons;
        }
    }

    if command_in_path("kscreen-doctor")
        && let Ok(out) = run_display_cmd(
            "kscreen-doctor",
            &["-j"],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        )
        && out.success
        && let Ok(text) = std::str::from_utf8(&out.stdout)
        && let Ok(mons) = parse_kscreen_doctor_json(text)
        && !mons.is_empty()
    {
        return mons;
    }

    Vec::new()
}

/// Lists connected display monitors on graphical Linux hosts, or returns an empty `Vec` on headless hosts.
pub fn namespace_display_monitors(
    cache: &Mutex<Option<CachedProbe>>,
) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
    let probe = resolve_probe(cache);
    Ok(enumerate_monitors_with_probe(&probe))
}

struct TempCaptureFile {
    path: PathBuf,
}

impl TempCaptureFile {
    fn new(ext: &str) -> Self {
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

    fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempCaptureFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn crop_rgb24(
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

fn maybe_crop_to_monitor(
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

fn read_bounded_file(path: &std::path::Path, max_bytes: usize) -> Result<Vec<u8>, String> {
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

fn capture_wayland_grim(
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let owned_args = build_grim_args(monitor);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_display_cmd("grim", &arg_refs, CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES)?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`grim` failed: {}", stderr.trim()));
    }
    parse_ppm_p6(&out.stdout)
}

fn capture_wayland_spectacle(
    host: &str,
    monitors: &[DisplayMonitorRecord],
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), S2Error> {
    // 1. Try direct `.ppm` output first (Qt QImageWriter writes binary PPM P6 with zero extra subprocess).
    let ppm_tmp = TempCaptureFile::new("ppm");
    let ppm_path = ppm_tmp.path_str();
    let ppm_args = build_spectacle_capture_args(&ppm_path);
    let ppm_arg_refs: Vec<&str> = ppm_args.iter().map(String::as_str).collect();

    let mut png_from_ppm: Option<TempCaptureFile> = None;
    let mut ppm_err_msg: Option<String> = None;

    match run_display_cmd("spectacle", &ppm_arg_refs, CAPTURE_TIMEOUT, 64 * 1024) {
        Ok(out) if out.success => match read_bounded_file(&ppm_tmp.path, MAX_CAPTURE_BYTES) {
            Ok(bytes) => {
                if let Ok(img) = parse_ppm_p6(&bytes) {
                    return Ok(maybe_crop_to_monitor(img, monitors, monitor));
                }
                // Some Spectacle builds force PNG encoding regardless of `.ppm` extension:
                // reuse the captured file without invoking `spectacle` a second time.
                if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                    let png_tmp = TempCaptureFile::new("png");
                    if std::fs::rename(&ppm_tmp.path, &png_tmp.path).is_ok() {
                        png_from_ppm = Some(png_tmp);
                    }
                } else {
                    ppm_err_msg = Some("`spectacle` `.ppm` output was not valid PPM P6".to_owned());
                }
            }
            Err(e) => {
                ppm_err_msg = Some(e);
            }
        },
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            ppm_err_msg = Some(format!("`spectacle` (.ppm) failed: {}", stderr.trim()));
        }
        Err(e) => {
            ppm_err_msg = Some(e);
        }
    }

    // 2. Fallback to `.png` + `crate::media::decode_image_file_with_probe` (always cleaned up via Drop).
    let png_tmp = match png_from_ppm {
        Some(existing) => existing,
        None => {
            let fresh_png = TempCaptureFile::new("png");
            let png_path = fresh_png.path_str();
            let png_args = build_spectacle_capture_args(&png_path);
            let png_arg_refs: Vec<&str> = png_args.iter().map(String::as_str).collect();
            let out = run_display_cmd("spectacle", &png_arg_refs, CAPTURE_TIMEOUT, 64 * 1024)
                .map_err(|e| {
                    let prefix = ppm_err_msg
                        .as_deref()
                        .map(|m| format!("{m}; "))
                        .unwrap_or_default();
                    S2Error::Adapter(format!("{prefix}{e}"))
                })?;
            if !out.success {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let prefix = ppm_err_msg
                    .as_deref()
                    .map(|m| format!("{m}; "))
                    .unwrap_or_default();
                return Err(S2Error::Adapter(format!(
                    "{prefix}`spectacle` (.png) failed: {}",
                    stderr.trim()
                )));
            }
            fresh_png
        }
    };

    let media_probe = crate::media::probe_linux_media();
    let decoded =
        crate::media::decode_image_file_with_probe(media_probe, host, &png_tmp.path_str())?;
    Ok(maybe_crop_to_monitor(
        (decoded.width, decoded.height, decoded.rgb),
        monitors,
        monitor,
    ))
}

// ============================================================================
// PURE-RUST D-BUS WIRE PROTOCOL V1 CLIENT (XDG-DESKTOP-PORTAL SCREENSHOT)
// ============================================================================

mod dbus_portal {
    #[cfg(any(unix, test))]
    use super::{decode_file_uri, percent_decode_uri_path};
    use s2_engine::S2Error;
    use std::path::PathBuf;
    use std::time::Duration;

    #[cfg(any(unix, test))]
    use std::io::Read;

    #[cfg(any(unix, test))]
    pub(super) const MSG_TYPE_METHOD_CALL: u8 = 1;
    #[cfg(any(unix, test))]
    pub(super) const MSG_TYPE_METHOD_RETURN: u8 = 2;
    #[cfg(any(unix, test))]
    pub(super) const MSG_TYPE_ERROR: u8 = 3;
    #[cfg(any(unix, test))]
    pub(super) const MSG_TYPE_SIGNAL: u8 = 4;

    #[cfg(any(unix, test))]
    const HEADER_FIELD_PATH: u8 = 1;
    #[cfg(any(unix, test))]
    const HEADER_FIELD_INTERFACE: u8 = 2;
    #[cfg(any(unix, test))]
    const HEADER_FIELD_MEMBER: u8 = 3;
    #[cfg(any(unix, test))]
    const HEADER_FIELD_ERROR_NAME: u8 = 4;
    #[cfg(any(unix, test))]
    const HEADER_FIELD_REPLY_SERIAL: u8 = 5;
    #[cfg(any(unix, test))]
    const HEADER_FIELD_DESTINATION: u8 = 6;
    #[cfg(any(unix, test))]
    const HEADER_FIELD_SIGNATURE: u8 = 8;

    /// Upper bound (1 MiB) on a single D-Bus message header+body to prevent unbounded allocation.
    #[cfg(any(unix, test))]
    pub(super) const MAX_DBUS_MESSAGE_BYTES: usize = 1024 * 1024;
    #[cfg(any(unix, test))]
    const MAX_VARIANT_DEPTH: usize = 32;
    #[cfg(unix)]
    const MAX_SASL_LINE_BYTES: usize = 512;

    #[cfg(any(unix, test))]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Endian {
        Little,
        Big,
    }

    #[cfg(any(unix, test))]
    impl Endian {
        pub(super) fn from_byte(b: u8) -> Result<Self, String> {
            match b {
                b'l' => Ok(Self::Little),
                b'B' => Ok(Self::Big),
                other => Err(format!("invalid D-Bus endianness flag 0x{other:02x}")),
            }
        }

        fn u32_from_bytes(self, bytes: [u8; 4]) -> u32 {
            match self {
                Self::Little => u32::from_le_bytes(bytes),
                Self::Big => u32::from_be_bytes(bytes),
            }
        }
    }

    #[cfg(any(unix, test))]
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) struct DbusMessage {
        pub(super) endian: Endian,
        pub(super) msg_type: u8,
        pub(super) serial: u32,
        pub(super) reply_serial: Option<u32>,
        pub(super) path: Option<String>,
        pub(super) interface: Option<String>,
        pub(super) member: Option<String>,
        pub(super) error_name: Option<String>,
        pub(super) signature: Option<String>,
        pub(super) body: Vec<u8>,
    }

    /// Parses a D-Bus address list (`DBUS_SESSION_BUS_ADDRESS`) and returns the first filesystem
    /// Unix socket path (`unix:path=...`), ignoring `abstract=`, `tcp:`, etc.
    #[cfg(any(unix, test))]
    pub(super) fn parse_dbus_unix_socket_path(address: &str) -> Option<PathBuf> {
        for entry in address.split(';') {
            let trimmed = entry.trim();
            let Some((transport, params)) = trimmed.split_once(':') else {
                continue;
            };
            if transport != "unix" {
                continue;
            }
            for kv in params.split(',') {
                if let Some((key, raw_val)) = kv.split_once('=')
                    && key == "path"
                {
                    let decoded = percent_decode_uri_path(raw_val);
                    if !decoded.is_empty() {
                        return Some(PathBuf::from(decoded));
                    }
                }
            }
        }
        None
    }

    /// Encodes the D-Bus SASL `EXTERNAL` authentication command for `uid`:
    /// `\0AUTH EXTERNAL <hex(ascii_decimal_uid)>\r\n`.
    #[cfg(any(unix, test))]
    pub(super) fn encode_dbus_external_auth(uid: u32) -> Vec<u8> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let uid_ascii = uid.to_string();
        let mut out = Vec::with_capacity(1 + "AUTH EXTERNAL ".len() + uid_ascii.len() * 2 + 2);
        out.push(0);
        out.extend_from_slice(b"AUTH EXTERNAL ");
        for b in uid_ascii.bytes() {
            out.push(HEX[(b >> 4) as usize]);
            out.push(HEX[(b & 0x0f) as usize]);
        }
        out.extend_from_slice(b"\r\n");
        out
    }

    #[cfg(unix)]
    fn current_unix_uid() -> Option<u32> {
        use std::os::unix::fs::MetadataExt;

        if let Ok(status) = std::fs::read_to_string("/proc/self/status")
            && let Some(uid) = super::parse_effective_uid_from_proc_status(&status)
        {
            return Some(uid);
        }
        std::fs::metadata("/proc/self").ok().map(|m| m.uid())
    }

    /// Resolves the active session D-Bus Unix domain socket path on Unix hosts.
    #[cfg(unix)]
    pub(super) fn resolve_dbus_session_socket_path() -> Option<PathBuf> {
        if let Some(addr) = crate::namespaces::non_empty_env("DBUS_SESSION_BUS_ADDRESS")
            && let Some(path) = parse_dbus_unix_socket_path(&addr)
            && path.exists()
        {
            return Some(path);
        }

        let child_env = super::display_child_env();
        if let Some((_, addr)) = child_env
            .iter()
            .find(|(k, _)| *k == "DBUS_SESSION_BUS_ADDRESS")
            && let Some(path) = parse_dbus_unix_socket_path(addr)
            && path.exists()
        {
            return Some(path);
        }

        let runtime_dir = crate::namespaces::non_empty_env("XDG_RUNTIME_DIR").or_else(|| {
            child_env
                .iter()
                .find(|(k, _)| *k == "XDG_RUNTIME_DIR")
                .map(|(_, v)| v.clone())
        });
        if let Some(rt) = runtime_dir {
            let candidate = PathBuf::from(rt).join("bus");
            if candidate.exists() {
                return Some(candidate);
            }
        }

        if let Some(uid) = current_unix_uid() {
            let candidate = PathBuf::from(format!("/run/user/{uid}/bus"));
            if candidate.exists() {
                return Some(candidate);
            }
        }

        None
    }

    /// Non-Unix stub so `s2-adapter-linux` compiles cleanly on Windows/non-Unix targets.
    #[cfg(not(unix))]
    pub(super) fn resolve_dbus_session_socket_path() -> Option<PathBuf> {
        None
    }

    #[cfg(any(unix, test))]
    fn checked_align_up(offset: usize, align: usize) -> Option<usize> {
        let rem = offset % align;
        if rem == 0 {
            Some(offset)
        } else {
            offset.checked_add(align - rem)
        }
    }

    #[cfg(any(unix, test))]
    fn pad_to(buf: &mut Vec<u8>, align: usize) {
        let rem = buf.len() % align;
        if rem != 0 {
            buf.resize(buf.len() + (align - rem), 0);
        }
    }

    #[cfg(any(unix, test))]
    fn push_dbus_string(buf: &mut Vec<u8>, value: &str) {
        pad_to(buf, 4);
        buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
        buf.extend_from_slice(value.as_bytes());
        buf.push(0);
    }

    #[cfg(any(unix, test))]
    fn push_header_field(buf: &mut Vec<u8>, code: u8, sig_char: u8, value: &str) {
        // Each `(y, v)` header field struct is aligned to an 8-byte boundary.
        pad_to(buf, 8);
        buf.push(code);
        buf.push(1);
        buf.push(sig_char);
        buf.push(0);
        if sig_char == b'g' {
            buf.push(value.len() as u8);
            buf.extend_from_slice(value.as_bytes());
            buf.push(0);
        } else {
            push_dbus_string(buf, value);
        }
    }

    /// Builds a little-endian D-Bus wire protocol v1 `METHOD_CALL` frame.
    #[cfg(any(unix, test))]
    pub(super) fn build_dbus_method_call(
        serial: u32,
        dest: &str,
        path: &str,
        interface: &str,
        member: &str,
        signature: Option<&str>,
        body: &[u8],
    ) -> Vec<u8> {
        let mut buf = Vec::with_capacity(128 + body.len());
        buf.push(b'l');
        buf.push(MSG_TYPE_METHOD_CALL);
        buf.push(0); // flags
        buf.push(1); // major protocol version
        buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
        buf.extend_from_slice(&serial.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // placeholder for header fields byte length

        let fields_start = buf.len();
        push_header_field(&mut buf, HEADER_FIELD_PATH, b'o', path);
        push_header_field(&mut buf, HEADER_FIELD_INTERFACE, b's', interface);
        push_header_field(&mut buf, HEADER_FIELD_MEMBER, b's', member);
        push_header_field(&mut buf, HEADER_FIELD_DESTINATION, b's', dest);
        if let Some(sig) = signature
            && !sig.is_empty()
        {
            push_header_field(&mut buf, HEADER_FIELD_SIGNATURE, b'g', sig);
        }

        let fields_len = (buf.len() - fields_start) as u32;
        buf[12..16].copy_from_slice(&fields_len.to_le_bytes());
        pad_to(&mut buf, 8);
        buf.extend_from_slice(body);
        buf
    }

    #[cfg(any(unix, test))]
    pub(super) fn build_dbus_hello_call(serial: u32) -> Vec<u8> {
        build_dbus_method_call(
            serial,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            None,
            &[],
        )
    }

    #[cfg(any(unix, test))]
    pub(super) fn build_dbus_add_match_call(serial: u32, rule: &str) -> Vec<u8> {
        let mut body = Vec::with_capacity(rule.len() + 5);
        push_dbus_string(&mut body, rule);
        build_dbus_method_call(
            serial,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
            Some("s"),
            &body,
        )
    }

    /// Builds an `org.freedesktop.portal.Screenshot.Screenshot` call (`sa{sv}`) with
    /// `interactive = false` and `handle_token`.
    #[cfg(any(unix, test))]
    pub(super) fn build_portal_screenshot_call(serial: u32, handle_token: &str) -> Vec<u8> {
        let mut body = Vec::with_capacity(96 + handle_token.len());
        // parent_window: ""
        push_dbus_string(&mut body, "");
        // options: a{sv}
        pad_to(&mut body, 4);
        let array_len_pos = body.len();
        body.extend_from_slice(&0u32.to_le_bytes());
        // Dict entry `{sv}` elements are 8-byte aligned even before the first element.
        pad_to(&mut body, 8);
        let array_start = body.len();

        // Entry 1: "interactive": variant(bool, false)
        pad_to(&mut body, 8);
        push_dbus_string(&mut body, "interactive");
        body.extend_from_slice(&[1, b'b', 0]);
        pad_to(&mut body, 4);
        body.extend_from_slice(&0u32.to_le_bytes());

        // Entry 2: "handle_token": variant(string, handle_token)
        pad_to(&mut body, 8);
        push_dbus_string(&mut body, "handle_token");
        body.extend_from_slice(&[1, b's', 0]);
        push_dbus_string(&mut body, handle_token);

        let array_len = (body.len() - array_start) as u32;
        body[array_len_pos..array_len_pos + 4].copy_from_slice(&array_len.to_le_bytes());

        build_dbus_method_call(
            serial,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Screenshot",
            "Screenshot",
            Some("sa{sv}"),
            &body,
        )
    }

    #[cfg(any(unix, test))]
    fn align_pos(limit: usize, pos: &mut usize, align: usize) -> Result<(), String> {
        let aligned =
            checked_align_up(*pos, align).ok_or_else(|| "D-Bus offset overflow".to_owned())?;
        if aligned > limit {
            return Err("unexpected EOF while aligning D-Bus value".into());
        }
        *pos = aligned;
        Ok(())
    }

    #[cfg(any(unix, test))]
    fn read_u32(buf: &[u8], pos: &mut usize, endian: Endian) -> Result<u32, String> {
        align_pos(buf.len(), pos, 4)?;
        let end = pos
            .checked_add(4)
            .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
        let slice = buf
            .get(*pos..end)
            .ok_or_else(|| "unexpected EOF reading D-Bus uint32".to_owned())?;
        *pos = end;
        Ok(endian.u32_from_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    #[cfg(any(unix, test))]
    fn read_string(buf: &[u8], pos: &mut usize, endian: Endian) -> Result<String, String> {
        let len = read_u32(buf, pos, endian)? as usize;
        let str_end = pos
            .checked_add(len)
            .ok_or_else(|| "D-Bus string length overflow".to_owned())?;
        let nul_end = str_end
            .checked_add(1)
            .ok_or_else(|| "D-Bus string length overflow".to_owned())?;
        let raw = buf
            .get(*pos..str_end)
            .ok_or_else(|| "unexpected EOF reading D-Bus string".to_owned())?;
        if buf.get(str_end) != Some(&0) {
            return Err("D-Bus string missing trailing NUL byte".into());
        }
        *pos = nul_end;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| "non-UTF-8 D-Bus string".to_owned())
    }

    #[cfg(any(unix, test))]
    fn read_signature(buf: &[u8], pos: &mut usize) -> Result<String, String> {
        let len = *buf
            .get(*pos)
            .ok_or_else(|| "unexpected EOF reading D-Bus signature length".to_owned())?
            as usize;
        let sig_start = *pos + 1;
        let sig_end = sig_start + len;
        let raw = buf
            .get(sig_start..sig_end)
            .ok_or_else(|| "unexpected EOF reading D-Bus signature".to_owned())?;
        if buf.get(sig_end) != Some(&0) {
            return Err("D-Bus signature missing trailing NUL byte".into());
        }
        *pos = sig_end + 1;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| "non-UTF-8 D-Bus signature".to_owned())
    }

    #[cfg(any(unix, test))]
    fn type_alignment(sig: &str) -> Result<usize, String> {
        match sig.as_bytes().first().copied() {
            Some(b'y' | b'g' | b'v') => Ok(1),
            Some(b'n' | b'q') => Ok(2),
            Some(b'b' | b'i' | b'u' | b'h' | b's' | b'o' | b'a') => Ok(4),
            Some(b'x' | b't' | b'd' | b'(' | b'{') => Ok(8),
            _ => Err(format!("unsupported D-Bus signature `{sig}`")),
        }
    }

    #[cfg(any(unix, test))]
    fn split_single_complete_type(sig: &str) -> Result<(&str, &str), String> {
        let bytes = sig.as_bytes();
        let first = *bytes
            .first()
            .ok_or_else(|| "empty D-Bus type signature".to_owned())?;
        match first {
            b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b'h' | b's' | b'o'
            | b'g' | b'v' => Ok((&sig[..1], &sig[1..])),
            b'a' => {
                let (elem, rest) = split_single_complete_type(&sig[1..])?;
                Ok((&sig[..1 + elem.len()], rest))
            }
            b'(' | b'{' => {
                let close = if first == b'(' { b')' } else { b'}' };
                let mut depth = 0usize;
                for (idx, &b) in bytes.iter().enumerate() {
                    if b == first {
                        depth += 1;
                    } else if b == close {
                        depth -= 1;
                        if depth == 0 {
                            return Ok((&sig[..=idx], &sig[idx + 1..]));
                        }
                    }
                }
                Err(format!("unterminated D-Bus container signature `{sig}`"))
            }
            other => Err(format!(
                "invalid D-Bus type code '{}'",
                char::from(other)
            )),
        }
    }

    #[cfg(any(unix, test))]
    fn skip_dbus_value(
        buf: &[u8],
        pos: &mut usize,
        sig: &str,
        endian: Endian,
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_VARIANT_DEPTH {
            return Err("D-Bus variant nesting depth exceeded".into());
        }
        let (ty, rest) = split_single_complete_type(sig)?;
        if !rest.is_empty() {
            return Err(format!("expected single D-Bus complete type, got `{sig}`"));
        }
        let align = type_alignment(ty)?;
        align_pos(buf.len(), pos, align)?;
        match ty.as_bytes()[0] {
            b'y' => {
                let end = pos
                    .checked_add(1)
                    .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
                if end > buf.len() {
                    return Err("unexpected EOF skipping D-Bus byte".into());
                }
                *pos = end;
                Ok(())
            }
            b'n' | b'q' => {
                let end = pos
                    .checked_add(2)
                    .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
                if end > buf.len() {
                    return Err("unexpected EOF skipping D-Bus 16-bit int".into());
                }
                *pos = end;
                Ok(())
            }
            b'b' | b'i' | b'u' | b'h' => {
                let end = pos
                    .checked_add(4)
                    .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
                if end > buf.len() {
                    return Err("unexpected EOF skipping D-Bus 32-bit value".into());
                }
                *pos = end;
                Ok(())
            }
            b'x' | b't' | b'd' => {
                let end = pos
                    .checked_add(8)
                    .ok_or_else(|| "D-Bus offset overflow".to_owned())?;
                if end > buf.len() {
                    return Err("unexpected EOF skipping D-Bus 64-bit value".into());
                }
                *pos = end;
                Ok(())
            }
            b's' | b'o' => {
                let _ = read_string(buf, pos, endian)?;
                Ok(())
            }
            b'g' => {
                let _ = read_signature(buf, pos)?;
                Ok(())
            }
            b'v' => {
                let inner_sig = read_signature(buf, pos)?;
                skip_dbus_value(buf, pos, &inner_sig, endian, depth + 1)
            }
            b'a' => {
                let array_len = read_u32(buf, pos, endian)? as usize;
                let elem_align = type_alignment(&ty[1..])?;
                align_pos(buf.len(), pos, elem_align)?;
                let end = pos
                    .checked_add(array_len)
                    .ok_or_else(|| "D-Bus array length overflow".to_owned())?;
                if end > buf.len() {
                    return Err("unexpected EOF skipping D-Bus array".into());
                }
                *pos = end;
                Ok(())
            }
            b'(' | b'{' => {
                let mut inner = &ty[1..ty.len() - 1];
                while !inner.is_empty() {
                    let (field_ty, next) = split_single_complete_type(inner)?;
                    skip_dbus_value(buf, pos, field_ty, endian, depth + 1)?;
                    inner = next;
                }
                Ok(())
            }
            _ => Err(format!("unsupported D-Bus type `{ty}`")),
        }
    }

    /// Parses a complete D-Bus wire protocol v1 message buffer (supports both `'l'` and `'B'`).
    #[cfg(any(unix, test))]
    pub(super) fn parse_dbus_message(raw: &[u8]) -> Result<DbusMessage, String> {
        if raw.len() < 16 {
            return Err("truncated D-Bus message header (< 16 bytes)".into());
        }
        let endian = Endian::from_byte(raw[0])?;
        let msg_type = raw[1];
        let version = raw[3];
        if version != 1 {
            return Err(format!("unsupported D-Bus protocol version {version}"));
        }
        let body_len = endian.u32_from_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
        let serial = endian.u32_from_bytes([raw[8], raw[9], raw[10], raw[11]]);
        let fields_len = endian.u32_from_bytes([raw[12], raw[13], raw[14], raw[15]]) as usize;

        let fields_end = 16usize
            .checked_add(fields_len)
            .ok_or_else(|| "D-Bus header fields length overflow".to_owned())?;
        let header_end = checked_align_up(fields_end, 8)
            .ok_or_else(|| "D-Bus header alignment overflow".to_owned())?;
        let total_len = header_end
            .checked_add(body_len)
            .ok_or_else(|| "D-Bus message size overflow".to_owned())?;
        if total_len > MAX_DBUS_MESSAGE_BYTES {
            return Err(format!(
                "D-Bus message size {total_len} exceeds {MAX_DBUS_MESSAGE_BYTES} byte limit"
            ));
        }
        if raw.len() < total_len {
            return Err(format!(
                "truncated D-Bus message: expected {total_len} bytes, got {}",
                raw.len()
            ));
        }

        let mut reply_serial = None;
        let mut path = None;
        let mut interface = None;
        let mut member = None;
        let mut error_name = None;
        let mut signature = None;

        let fields_slice = &raw[..fields_end];
        let mut pos = 16usize;
        while pos < fields_end {
            align_pos(fields_end, &mut pos, 8)?;
            if pos >= fields_end {
                break;
            }
            let code = fields_slice[pos];
            pos += 1;
            let sig = read_signature(fields_slice, &mut pos)?;
            match (code, sig.as_str()) {
                (HEADER_FIELD_PATH, "o") => {
                    path = Some(read_string(fields_slice, &mut pos, endian)?);
                }
                (HEADER_FIELD_INTERFACE, "s") => {
                    interface = Some(read_string(fields_slice, &mut pos, endian)?);
                }
                (HEADER_FIELD_MEMBER, "s") => {
                    member = Some(read_string(fields_slice, &mut pos, endian)?);
                }
                (HEADER_FIELD_ERROR_NAME, "s") => {
                    error_name = Some(read_string(fields_slice, &mut pos, endian)?);
                }
                (HEADER_FIELD_REPLY_SERIAL, "u") => {
                    reply_serial = Some(read_u32(fields_slice, &mut pos, endian)?);
                }
                (HEADER_FIELD_SIGNATURE, "g") => {
                    signature = Some(read_signature(fields_slice, &mut pos)?);
                }
                _ => {
                    skip_dbus_value(fields_slice, &mut pos, &sig, endian, 0)?;
                }
            }
        }

        Ok(DbusMessage {
            endian,
            msg_type,
            serial,
            reply_serial,
            path,
            interface,
            member,
            error_name,
            signature,
            body: raw[header_end..total_len].to_vec(),
        })
    }

    /// Reads one bounded D-Bus wire protocol v1 message from `reader` (max 1 MiB).
    #[cfg(any(unix, test))]
    pub(super) fn read_dbus_message<R: Read>(reader: &mut R) -> Result<DbusMessage, String> {
        let mut fixed = [0u8; 16];
        reader
            .read_exact(&mut fixed)
            .map_err(|e| format!("failed reading D-Bus message header: {e}"))?;

        let endian = Endian::from_byte(fixed[0])?;
        if fixed[3] != 1 {
            return Err(format!("unsupported D-Bus protocol version {}", fixed[3]));
        }
        let body_len = endian.u32_from_bytes([fixed[4], fixed[5], fixed[6], fixed[7]]) as usize;
        let fields_len =
            endian.u32_from_bytes([fixed[12], fixed[13], fixed[14], fixed[15]]) as usize;
        let fields_end = 16usize
            .checked_add(fields_len)
            .ok_or_else(|| "D-Bus header fields length overflow".to_owned())?;
        let header_end = checked_align_up(fields_end, 8)
            .ok_or_else(|| "D-Bus header alignment overflow".to_owned())?;
        let total_len = header_end
            .checked_add(body_len)
            .ok_or_else(|| "D-Bus message size overflow".to_owned())?;
        if total_len > MAX_DBUS_MESSAGE_BYTES {
            return Err(format!(
                "D-Bus message size {total_len} exceeds {MAX_DBUS_MESSAGE_BYTES} byte limit"
            ));
        }

        let mut raw = vec![0u8; total_len];
        raw[..16].copy_from_slice(&fixed);
        if total_len > 16 {
            reader
                .read_exact(&mut raw[16..])
                .map_err(|e| format!("failed reading D-Bus message payload: {e}"))?;
        }
        parse_dbus_message(&raw)
    }

    /// Parses a single D-Bus object path (`o`) from a `METHOD_RETURN` body.
    #[cfg(any(unix, test))]
    pub(super) fn parse_object_path_body(body: &[u8], endian: Endian) -> Result<String, String> {
        let mut pos = 0usize;
        let path = read_string(body, &mut pos, endian)?;
        if path.is_empty() {
            return Err("empty D-Bus object path in portal reply".into());
        }
        Ok(path)
    }

    /// Formats a descriptive message for a D-Bus `ERROR` reply.
    #[cfg(any(unix, test))]
    pub(super) fn format_dbus_error(msg: &DbusMessage) -> String {
        let name = msg
            .error_name
            .as_deref()
            .unwrap_or("org.freedesktop.DBus.Error.Failed");
        if msg.signature.as_deref().is_some_and(|s| s.starts_with('s')) {
            let mut pos = 0usize;
            if let Ok(detail) = read_string(&msg.body, &mut pos, msg.endian)
                && !detail.trim().is_empty()
            {
                return format!("{name}: {}", detail.trim());
            }
        }
        name.to_owned()
    }

    /// Parses an `org.freedesktop.portal.Request.Response` signal body (`ua{sv}`) and
    /// returns the percent-decoded local filesystem path from the `"uri"` variant entry.
    #[cfg(any(unix, test))]
    pub(super) fn parse_portal_response_body(
        body: &[u8],
        endian: Endian,
    ) -> Result<String, String> {
        let mut pos = 0usize;
        let response_code = read_u32(body, &mut pos, endian)?;
        if response_code != 0 {
            return Err(format!(
                "xdg-desktop-portal screenshot cancelled/denied (code {response_code})"
            ));
        }

        let array_len = read_u32(body, &mut pos, endian)? as usize;
        align_pos(body.len(), &mut pos, 8)?;
        let array_end = pos
            .checked_add(array_len)
            .ok_or_else(|| "D-Bus dict array length overflow".to_owned())?;
        if array_end > body.len() {
            return Err("truncated D-Bus dict array in portal Response".into());
        }

        let dict_slice = &body[..array_end];
        let mut uri_value: Option<String> = None;
        while pos < array_end {
            align_pos(array_end, &mut pos, 8)?;
            if pos >= array_end {
                break;
            }
            let key = read_string(dict_slice, &mut pos, endian)?;
            let sig = read_signature(dict_slice, &mut pos)?;
            if key == "uri" && sig == "s" {
                uri_value = Some(read_string(dict_slice, &mut pos, endian)?);
            } else {
                skip_dbus_value(dict_slice, &mut pos, &sig, endian, 0)?;
            }
        }

        let uri = uri_value
            .ok_or_else(|| "xdg-desktop-portal Response missing string `uri` entry".to_owned())?;
        decode_file_uri(&uri)
            .ok_or_else(|| format!("xdg-desktop-portal returned non-file URI `{uri}`"))
    }

    #[cfg(unix)]
    fn read_sasl_line(stream: &mut std::os::unix::net::UnixStream) -> Result<String, String> {
        let mut line = Vec::with_capacity(64);
        let mut byte = [0u8; 1];
        loop {
            match stream.read(&mut byte) {
                Ok(0) => {
                    return Err("unexpected EOF during D-Bus SASL handshake".into());
                }
                Ok(_) => {
                    line.push(byte[0]);
                    if byte[0] == b'\n' {
                        break;
                    }
                    if line.len() >= MAX_SASL_LINE_BYTES {
                        return Err("D-Bus SASL response line exceeded 512 byte limit".into());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("D-Bus SASL read failed: {e}")),
            }
        }
        String::from_utf8(line).map_err(|_| "non-UTF-8 D-Bus SASL response".to_owned())
    }

    #[cfg(unix)]
    fn read_next_with_deadline(
        stream: &mut std::os::unix::net::UnixStream,
        deadline: std::time::Instant,
        context: &str,
    ) -> Result<DbusMessage, S2Error> {
        let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return Err(S2Error::Adapter(format!("timed out {context}")));
        };
        if remaining.is_zero() {
            return Err(S2Error::Adapter(format!("timed out {context}")));
        }
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|e| S2Error::Adapter(format!("failed to set D-Bus read timeout: {e}")))?;
        read_dbus_message(stream).map_err(|e| {
            if std::time::Instant::now() >= deadline {
                S2Error::Adapter(format!("timed out {context}"))
            } else {
                S2Error::Adapter(e)
            }
        })
    }

    /// Executes the single-connection `Hello` -> `AddMatch` -> `Screenshot.Screenshot` ->
    /// `Request.Response` flow over the session D-Bus Unix socket.
    #[cfg(unix)]
    pub(super) fn request_portal_screenshot_path(
        handle_token: &str,
        timeout: Duration,
    ) -> Result<String, S2Error> {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        use std::time::Instant;

        let sock_path = resolve_dbus_session_socket_path().ok_or_else(|| {
            S2Error::Adapter(
                "unable to locate D-Bus session bus socket (DBUS_SESSION_BUS_ADDRESS / XDG_RUNTIME_DIR/bus)"
                    .into(),
            )
        })?;
        let uid = current_unix_uid().ok_or_else(|| {
            S2Error::Adapter("unable to determine effective UID for D-Bus SASL EXTERNAL auth".into())
        })?;

        let mut stream = UnixStream::connect(&sock_path).map_err(|e| {
            S2Error::Adapter(format!(
                "failed to connect to D-Bus session bus `{}`: {e}",
                sock_path.display()
            ))
        })?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| S2Error::Adapter(format!("failed to set D-Bus read timeout: {e}")))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| S2Error::Adapter(format!("failed to set D-Bus write timeout: {e}")))?;

        // 1. D-Bus SASL EXTERNAL handshake
        let auth_cmd = encode_dbus_external_auth(uid);
        stream
            .write_all(&auth_cmd)
            .and_then(|()| stream.flush())
            .map_err(|e| S2Error::Adapter(format!("D-Bus SASL EXTERNAL write failed: {e}")))?;
        let auth_reply = read_sasl_line(&mut stream).map_err(S2Error::Adapter)?;
        if !auth_reply.starts_with("OK ") {
            return Err(S2Error::Adapter(format!(
                "D-Bus SASL EXTERNAL auth rejected: {}",
                auth_reply.trim()
            )));
        }
        stream
            .write_all(b"BEGIN\r\n")
            .and_then(|()| stream.flush())
            .map_err(|e| S2Error::Adapter(format!("D-Bus SASL BEGIN write failed: {e}")))?;

        let deadline = Instant::now() + timeout;

        // 2. org.freedesktop.DBus.Hello (serial 1)
        let hello = build_dbus_hello_call(1);
        stream
            .write_all(&hello)
            .and_then(|()| stream.flush())
            .map_err(|e| S2Error::Adapter(format!("D-Bus Hello write failed: {e}")))?;
        loop {
            let msg = read_next_with_deadline(&mut stream, deadline, "waiting for D-Bus Hello reply")?;
            if msg.reply_serial == Some(1) {
                match msg.msg_type {
                    MSG_TYPE_METHOD_RETURN => break,
                    MSG_TYPE_ERROR => {
                        return Err(S2Error::Adapter(format!(
                            "D-Bus Hello failed: {}",
                            format_dbus_error(&msg)
                        )));
                    }
                    _ => {}
                }
            }
        }

        // 3. org.freedesktop.DBus.AddMatch (serial 2) so both dbus-broker and dbus-daemon deliver Response
        let add_match = build_dbus_add_match_call(
            2,
            "type='signal',interface='org.freedesktop.portal.Request',member='Response'",
        );
        stream
            .write_all(&add_match)
            .and_then(|()| stream.flush())
            .map_err(|e| S2Error::Adapter(format!("D-Bus AddMatch write failed: {e}")))?;
        loop {
            let msg =
                read_next_with_deadline(&mut stream, deadline, "waiting for D-Bus AddMatch reply")?;
            if msg.reply_serial == Some(2) {
                match msg.msg_type {
                    MSG_TYPE_METHOD_RETURN => break,
                    MSG_TYPE_ERROR => {
                        return Err(S2Error::Adapter(format!(
                            "D-Bus AddMatch failed: {}",
                            format_dbus_error(&msg)
                        )));
                    }
                    _ => {}
                }
            }
        }

        // 4. org.freedesktop.portal.Screenshot.Screenshot (serial 3)
        let screenshot_call = build_portal_screenshot_call(3, handle_token);
        stream
            .write_all(&screenshot_call)
            .and_then(|()| stream.flush())
            .map_err(|e| {
                S2Error::Adapter(format!("D-Bus Screenshot.Screenshot write failed: {e}"))
            })?;

        // 5. Await METHOD_RETURN (request object path) and unicast Request.Response signal
        let mut request_path: Option<String> = None;
        let token_suffix = format!("/{handle_token}");
        loop {
            let msg = read_next_with_deadline(
                &mut stream,
                deadline,
                &format!(
                    "after {}s waiting for `org.freedesktop.portal.Screenshot` Response signal",
                    timeout.as_secs()
                ),
            )?;

            if msg.reply_serial == Some(3) {
                match msg.msg_type {
                    MSG_TYPE_METHOD_RETURN => {
                        let req_path =
                            parse_object_path_body(&msg.body, msg.endian).map_err(S2Error::Adapter)?;
                        request_path = Some(req_path);
                    }
                    MSG_TYPE_ERROR => {
                        return Err(S2Error::Adapter(format!(
                            "`org.freedesktop.portal.Screenshot.Screenshot` failed: {}",
                            format_dbus_error(&msg)
                        )));
                    }
                    _ => {}
                }
                continue;
            }

            if msg.msg_type == MSG_TYPE_SIGNAL
                && msg.interface.as_deref() == Some("org.freedesktop.portal.Request")
                && msg.member.as_deref() == Some("Response")
            {
                let matches = match request_path.as_deref() {
                    Some(expected) => msg.path.as_deref() == Some(expected),
                    None => msg
                        .path
                        .as_deref()
                        .is_some_and(|p| p.ends_with(&token_suffix)),
                };
                if matches {
                    return parse_portal_response_body(&msg.body, msg.endian)
                        .map_err(S2Error::Adapter);
                }
            }
        }
    }

    #[cfg(not(unix))]
    pub(super) fn request_portal_screenshot_path(
        _handle_token: &str,
        _timeout: Duration,
    ) -> Result<String, S2Error> {
        Err(S2Error::Adapter(
            "xdg-desktop-portal D-Bus capture requires a Unix platform".into(),
        ))
    }
}

struct RemoveFileOnDrop {
    path: PathBuf,
}

impl Drop for RemoveFileOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn capture_via_xdg_portal(
    host: &str,
    monitors: &[DisplayMonitorRecord],
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), S2Error> {
    static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let handle_token = format!("s2_{pid}_{seq}");

    let file_path =
        dbus_portal::request_portal_screenshot_path(&handle_token, PORTAL_RESPONSE_TIMEOUT)?;

    // Immediately remove the portal's saved screenshot file on scope exit so S² never
    // litters `~/Pictures/Screenshot-*.png`.
    let _cleanup = RemoveFileOnDrop {
        path: PathBuf::from(&file_path),
    };

    let media_probe = crate::media::probe_linux_media();
    let decoded = crate::media::decode_image_file_with_probe(media_probe, host, &file_path)?;
    Ok(maybe_crop_to_monitor(
        (decoded.width, decoded.height, decoded.rgb),
        monitors,
        monitor,
    ))
}

fn capture_x11_import(
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let owned_args = build_imagemagick_import_args(monitor);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_display_cmd("import", &arg_refs, CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES)?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`import` (ImageMagick) failed: {}", stderr.trim()));
    }
    parse_ppm_p6(&out.stdout)
}

fn capture_x11_ffmpeg(
    display: &str,
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let (owned_args, is_raw_rgb24) = build_ffmpeg_x11grab_args(display, monitor);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_display_cmd("ffmpeg", &arg_refs, CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES)?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`ffmpeg` x11grab failed: {}", stderr.trim()));
    }

    if is_raw_rgb24 {
        let mon = monitor.ok_or_else(|| "missing monitor geometry for raw x11grab".to_owned())?;
        let expected_len = (mon.width as usize)
            .checked_mul(mon.height as usize)
            .and_then(|px| px.checked_mul(3))
            .ok_or_else(|| {
                format!(
                    "monitor dimensions {}x{} overflow RGB24 buffer size",
                    mon.width, mon.height
                )
            })?;
        if out.stdout.len() < expected_len {
            return Err(format!(
                "truncated `ffmpeg` raw RGB24 frame: expected {expected_len} bytes for {}x{}, got {}",
                mon.width,
                mon.height,
                out.stdout.len()
            ));
        }
        Ok((mon.width, mon.height, out.stdout[..expected_len].to_vec()))
    } else {
        parse_ppm_p6(&out.stdout)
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
        Some(id) => format!("system.display.capture/{id}"),
        None => "system.display.capture".into(),
    };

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

    let (src_w, src_h, raw_rgb) = if probe.wayland {
        let has_grim = command_in_path("grim");
        let has_spectacle = command_in_path("spectacle");
        let has_portal =
            dbus_portal::resolve_dbus_session_socket_path().is_some() || command_in_path("gdbus");
        if !has_grim && !has_spectacle && !has_portal {
            return Err(capability_unavailable(
                &probe,
                host,
                &namespace,
                "Wayland screenshot capture requires `grim` (wlroots/Hyprland/Sway), `spectacle` (KDE Plasma), or a reachable D-Bus session bus (`xdg-desktop-portal`)",
            ));
        }

        if has_grim {
            match capture_wayland_grim(target) {
                Ok(img) => img,
                Err(grim_err) if has_spectacle => {
                    capture_wayland_spectacle(host, &monitors, target).map_err(|spec_err| {
                        match spec_err {
                            S2Error::CapabilityUnavailable { .. } => spec_err,
                            other => S2Error::Adapter(format!("{grim_err}; fallback {other}")),
                        }
                    })?
                }
                Err(grim_err) if has_portal => {
                    capture_via_xdg_portal(host, &monitors, target).map_err(|portal_err| {
                        match portal_err {
                            S2Error::CapabilityUnavailable { .. } => portal_err,
                            other => S2Error::Adapter(format!("{grim_err}; fallback {other}")),
                        }
                    })?
                }
                Err(grim_err) => return Err(S2Error::Adapter(grim_err)),
            }
        } else if has_spectacle {
            match capture_wayland_spectacle(host, &monitors, target) {
                Ok(img) => img,
                Err(spec_err) if has_portal => {
                    capture_via_xdg_portal(host, &monitors, target).map_err(|portal_err| {
                        match portal_err {
                            S2Error::CapabilityUnavailable { .. } => portal_err,
                            other => S2Error::Adapter(format!("{spec_err}; fallback {other}")),
                        }
                    })?
                }
                Err(spec_err) => return Err(spec_err),
            }
        } else {
            capture_via_xdg_portal(host, &monitors, target)?
        }
    } else {
        let has_import = command_in_path("import");
        let has_ffmpeg = command_in_path("ffmpeg");
        if !has_import && !has_ffmpeg {
            return Err(capability_unavailable(
                &probe,
                host,
                &namespace,
                "X11 screenshot capture requires `import` (ImageMagick) or `ffmpeg` in PATH (install e.g. `sudo apt install imagemagick` or `sudo apt install ffmpeg`)",
            ));
        }

        let (_, detected_x11, _) = detect_display_env();
        let display_env = detected_x11.unwrap_or_else(|| ":0.0".to_owned());
        if has_import {
            match capture_x11_import(target) {
                Ok(img) => img,
                Err(import_err) if has_ffmpeg => {
                    capture_x11_ffmpeg(&display_env, target).map_err(|ff_err| {
                        S2Error::Adapter(format!("{import_err}; fallback {ff_err}"))
                    })?
                }
                Err(import_err) => return Err(S2Error::Adapter(import_err)),
            }
        } else {
            capture_x11_ffmpeg(&display_env, target).map_err(S2Error::Adapter)?
        }
    };

    Ok(finalize_captured_image(
        monitor_id,
        src_w,
        src_h,
        raw_rgb,
        opts,
    ))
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
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.take(max_stdout_bytes as u64).read_to_end(&mut buf);
        }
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
                thread::sleep(Duration::from_millis(8));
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
    use crate::namespaces::{ProbeSignals, build_capabilities};
    use crate::{InitSystem, LinuxAdapter};
    use s2_engine::PlatformAdapter;
    use s2_spec::DisplayColorMode;

    #[test]
    fn parse_xrandr_output_handles_multi_monitor_primary_offsets_and_refresh_rate() {
        let sample = "\
Screen 0: minimum 320 x 200, current 6400 x 1440, maximum 16384 x 16384
HDMI-1 connected 1920x1080+2560+180 (normal left inverted right x axis y axis) 527mm x 296mm
   1920x1080     60.00*+  50.00    59.94
   1280x720      60.00
DP-1 connected primary 2560x1440+0+0 (normal left inverted right x axis y axis) 597mm x 336mm
   2560x1440     59.95 + 143.97*  119.99   99.95
   1920x1080     60.00    50.00
DP-2 disconnected (normal left inverted right x axis y axis)
VGA-1 connected (normal left inverted right x axis y axis)
   1024x768      60.00
DVI-D-1 connected 1920x1080-1920+0 (normal left inverted right x axis y axis) 480mm x 270mm
   1920x1080     74.97*   60.00
";

        let mons = parse_xrandr_output(sample);
        assert_eq!(mons.len(), 3, "disconnected and disabled outputs must be omitted");

        // Primary first, then (x, y) ascending: DP-1 (primary), DVI-D-1 (x=-1920), HDMI-1 (x=2560)
        assert_eq!(mons[0].id, "mon-1");
        assert_eq!(mons[0].native_id, "DP-1");
        assert_eq!(mons[0].width, 2560);
        assert_eq!(mons[0].height, 1440);
        assert_eq!(mons[0].x, 0);
        assert_eq!(mons[0].y, 0);
        assert_eq!(mons[0].refresh_hz, 144);
        assert_eq!(mons[0].scale, 1.0);
        assert!(mons[0].primary);

        assert_eq!(mons[1].id, "mon-2");
        assert_eq!(mons[1].native_id, "DVI-D-1");
        assert_eq!(mons[1].width, 1920);
        assert_eq!(mons[1].height, 1080);
        assert_eq!(mons[1].x, -1920);
        assert_eq!(mons[1].y, 0);
        assert_eq!(mons[1].refresh_hz, 75);
        assert!(!mons[1].primary);

        assert_eq!(mons[2].id, "mon-3");
        assert_eq!(mons[2].native_id, "HDMI-1");
        assert_eq!(mons[2].width, 1920);
        assert_eq!(mons[2].height, 1080);
        assert_eq!(mons[2].x, 2560);
        assert_eq!(mons[2].y, 180);
        assert_eq!(mons[2].refresh_hz, 60);
        assert!(!mons[2].primary);
    }

    #[test]
    fn parse_hyprctl_monitors_json_sorts_focused_first_and_skips_disabled() {
        let sample = r#"[
            {
                "id": 1,
                "name": "HDMI-A-1",
                "description": "LG Electronics LG ULTRAGEAR 1234",
                "width": 2560,
                "height": 1440,
                "x": 3840,
                "y": 0,
                "refreshRate": 143.998,
                "scale": 1.0,
                "focused": false,
                "disabled": false
            },
            {
                "id": 0,
                "name": "DP-1",
                "description": "Dell Inc. DELL U2723QE",
                "width": 3840,
                "height": 2160,
                "x": 0,
                "y": 0,
                "refreshRate": 59.997,
                "scale": 1.5,
                "focused": true,
                "disabled": false
            },
            {
                "id": 2,
                "name": "eDP-1",
                "description": "Built-in Disabled Panel",
                "width": 1920,
                "height": 1080,
                "x": 0,
                "y": 2160,
                "refreshRate": 60.0,
                "scale": 1.25,
                "focused": false,
                "disabled": true
            }
        ]"#;

        let mons = parse_hyprctl_monitors_json(sample).unwrap();
        assert_eq!(mons.len(), 2);

        assert_eq!(mons[0].id, "mon-1");
        assert_eq!(mons[0].native_id, "DP-1");
        assert_eq!(mons[0].name, "Dell Inc. DELL U2723QE");
        assert_eq!(mons[0].width, 3840);
        assert_eq!(mons[0].height, 2160);
        assert_eq!(mons[0].x, 0);
        assert_eq!(mons[0].y, 0);
        assert_eq!(mons[0].refresh_hz, 60);
        assert_eq!(mons[0].scale, 1.5);
        assert!(mons[0].primary);

        assert_eq!(mons[1].id, "mon-2");
        assert_eq!(mons[1].native_id, "HDMI-A-1");
        assert_eq!(mons[1].name, "LG Electronics LG ULTRAGEAR 1234");
        assert_eq!(mons[1].width, 2560);
        assert_eq!(mons[1].height, 1440);
        assert_eq!(mons[1].x, 3840);
        assert_eq!(mons[1].y, 0);
        assert_eq!(mons[1].refresh_hz, 144);
        assert_eq!(mons[1].scale, 1.0);
        assert!(!mons[1].primary);

        assert!(parse_hyprctl_monitors_json("{not json").is_err());
    }

    #[test]
    fn parse_wlr_randr_output_extracts_current_mode_position_scale_and_skips_disabled() {
        let sample = "\
HDMI-A-1 \"LG Electronics LG ULTRAGEAR (HDMI-A-1)\"
  Make: LG Electronics
  Model: LG ULTRAGEAR
  Physical size: 600x340 mm
  Enabled: yes
  Modes:
    2560x1440 px, 143.998001 Hz (current)
    1920x1080 px, 60.000000 Hz (preferred)
  Position: 2560,0
  Transform: normal
  Scale: 1.000000
DP-1 \"Dell Inc. DELL U2723QE (DP-1)\"
  Make: Dell Inc.
  Model: DELL U2723QE
  Enabled: yes
  Modes:
    3840x2160 px, 59.997002 Hz (preferred, current)
    2560x1440 px, 59.951000 Hz
  Position: 0,0
  Transform: normal
  Scale: 1.500000
eDP-1 \"Sharp Built-in\"
  Enabled: no
  Modes:
    1920x1080 px, 60.000000 Hz (preferred)
";

        let mons = parse_wlr_randr_output(sample);
        assert_eq!(mons.len(), 2);

        // Sorted by (x, y) ascending -> DP-1 at (0, 0) becomes mon-1 (primary), HDMI-A-1 at (2560, 0) becomes mon-2.
        assert_eq!(mons[0].id, "mon-1");
        assert_eq!(mons[0].native_id, "DP-1");
        assert_eq!(mons[0].name, "Dell Inc. DELL U2723QE (DP-1)");
        assert_eq!(mons[0].width, 3840);
        assert_eq!(mons[0].height, 2160);
        assert_eq!(mons[0].x, 0);
        assert_eq!(mons[0].y, 0);
        assert_eq!(mons[0].refresh_hz, 60);
        assert_eq!(mons[0].scale, 1.5);
        assert!(mons[0].primary);

        assert_eq!(mons[1].id, "mon-2");
        assert_eq!(mons[1].native_id, "HDMI-A-1");
        assert_eq!(mons[1].width, 2560);
        assert_eq!(mons[1].height, 1440);
        assert_eq!(mons[1].x, 2560);
        assert_eq!(mons[1].y, 0);
        assert_eq!(mons[1].refresh_hz, 144);
        assert_eq!(mons[1].scale, 1.0);
        assert!(!mons[1].primary);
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
        let mons = parse_xrandr_output(
            "DP-1 connected primary 1920x1080+0+0\n   1920x1080 60.00*\nHDMI-1 connected 1280x720+1920+0\n   1280x720 60.00*\n",
        );

        assert_eq!(resolve_target_monitor(&mons, None).unwrap().unwrap().id, "mon-1");
        assert_eq!(
            resolve_target_monitor(&mons, Some("primary")).unwrap().unwrap().id,
            "mon-1"
        );
        assert_eq!(
            resolve_target_monitor(&mons, Some("hdmi-1")).unwrap().unwrap().id,
            "mon-2"
        );
        assert_eq!(
            resolve_target_monitor(&mons, Some("MON-2")).unwrap().unwrap().native_id,
            "HDMI-1"
        );
        assert!(matches!(
            resolve_target_monitor(&mons, Some("DP-99")),
            Err(S2Error::NotFound { .. })
        ));

        // Command builders
        assert_eq!(
            build_grim_args(Some(&mons[1])),
            vec!["-t", "ppm", "-o", "HDMI-1", "-"]
        );
        assert_eq!(build_grim_args(None), vec!["-t", "ppm", "-"]);

        assert_eq!(
            build_imagemagick_import_args(Some(&mons[1])),
            vec!["-window", "root", "-crop", "1280x720+1920+0", "ppm:-"]
        );
        assert_eq!(
            build_imagemagick_import_args(None),
            vec!["-window", "root", "ppm:-"]
        );

        let (ff_args, is_raw) = build_ffmpeg_x11grab_args(":0.0", Some(&mons[1]));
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
    fn headless_degradation_omits_display_capabilities_and_returns_clean_errors() {
        // 1. Headless probe (neither WAYLAND_DISPLAY nor DISPLAY set)
        let headless_probe = LinuxNamespaceProbe::headless_stone();
        assert_eq!(display_backend_for_probe(&headless_probe), None);

        let headless_caps = build_capabilities(&headless_probe);
        assert!(
            !headless_caps
                .iter()
                .any(|d| d.namespace.starts_with("system.display")),
            "headless Linux hosts must never advertise system.display.* capabilities"
        );

        let headless =
            LinuxAdapter::with_namespace_probe(InitSystem::Systemd, headless_probe);

        // Monitor enumeration returns empty Vec on headless host
        let monitors = headless.namespace_display_monitors().unwrap();
        assert!(monitors.is_empty());

        // Screenshot capture returns CapabilityUnavailable with clear headless reason
        let err = headless
            .capture_display_screenshot(None, DisplayCaptureOptions::default())
            .unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                reason,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.display.capture");
                assert!(
                    reason.contains("headless") && reason.contains("WAYLAND_DISPLAY"),
                    "unexpected headless reason: {reason}"
                );
                assert!(siblings.iter().any(|s| s == "system.clock"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // Per-monitor capture also returns CapabilityUnavailable with keyed namespace
        let keyed_err = headless
            .capture_display_screenshot(Some("mon-1"), DisplayCaptureOptions::preview())
            .unwrap_err();
        match keyed_err {
            S2Error::CapabilityUnavailable { namespace, .. } => {
                assert_eq!(namespace, "system.display.capture/mon-1");
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // 2. Wayland session advertises backend "linux/wayland"
        let wayland_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            x11_display: Some(":0".into()),
            ..ProbeSignals::default()
        });
        assert_eq!(
            display_backend_for_probe(&wayland_probe),
            Some("linux/wayland")
        );
        let wayland_caps = build_capabilities(&wayland_probe);
        let wayland_disp: Vec<_> = wayland_caps
            .iter()
            .filter(|d| d.namespace.starts_with("system.display"))
            .collect();
        assert_eq!(wayland_disp.len(), 4);
        assert!(wayland_disp.iter().all(|d| d.backend == "linux/wayland"));

        // 3. Pure X11 session advertises backend "linux/x11"
        let x11_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            x11_display: Some(":0".into()),
            ..ProbeSignals::default()
        });
        assert_eq!(display_backend_for_probe(&x11_probe), Some("linux/x11"));
        let x11_caps = build_capabilities(&x11_probe);
        let x11_disp: Vec<_> = x11_caps
            .iter()
            .filter(|d| d.namespace.starts_with("system.display"))
            .collect();
        assert_eq!(x11_disp.len(), 4);
        assert!(x11_disp.iter().all(|d| d.backend == "linux/x11"));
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
    fn parse_kscreen_doctor_json_handles_multi_monitor_empty_and_inactive_outputs() {
        let sample = r#"{
            "outputs": [
                {
                    "name": "HDMI-A-1",
                    "connected": true,
                    "enabled": true,
                    "priority": 2,
                    "pos": { "x": 2560, "y": 180 },
                    "size": { "width": 1920, "height": 1080 },
                    "scale": 0.75,
                    "currentModeId": "2",
                    "modes": [
                        { "id": "1", "refreshRate": 59.94, "size": { "width": 1920, "height": 1080 } },
                        { "id": "2", "refreshRate": 119.98, "size": { "width": 1920, "height": 1080 } }
                    ],
                    "metadata": { "fullname": "LG UltraGear 27" }
                },
                {
                    "name": "DP-1",
                    "connected": true,
                    "enabled": true,
                    "priority": 1,
                    "pos": { "x": 0, "y": 0 },
                    "size": { "width": 2560, "height": 1440 },
                    "scale": 1.25,
                    "currentModeId": "1",
                    "modes": [
                        { "id": "1", "refreshRate": 143.998, "size": { "width": 2560, "height": 1440 } }
                    ],
                    "metadata": { "fullname": "Dell U2723QE" }
                },
                {
                    "name": "DP-2",
                    "connected": false,
                    "enabled": true,
                    "priority": 3,
                    "pos": { "x": 4480, "y": 0 },
                    "size": { "width": 1920, "height": 1080 },
                    "scale": 1.0,
                    "currentModeId": "1",
                    "modes": [
                        { "id": "1", "refreshRate": 60.0, "size": { "width": 1920, "height": 1080 } }
                    ]
                },
                {
                    "name": "eDP-1",
                    "connected": true,
                    "enabled": false,
                    "priority": 4,
                    "pos": { "x": 0, "y": 1440 },
                    "size": { "width": 1920, "height": 1080 },
                    "scale": 1.0
                },
                {
                    "name": "DP-3",
                    "connected": true,
                    "enabled": true,
                    "priority": 5,
                    "pos": { "x": 0, "y": 0 },
                    "size": { "width": 0, "height": 1080 },
                    "scale": 1.0
                }
            ]
        }"#;

        let mons = parse_kscreen_doctor_json(sample).unwrap();
        assert_eq!(
            mons.len(),
            2,
            "disconnected, disabled, and zero-width outputs must be skipped"
        );

        // Priority 1 (DP-1) sorted first as primary mon-1
        assert_eq!(mons[0].id, "mon-1");
        assert_eq!(mons[0].native_id, "DP-1");
        assert_eq!(mons[0].name, "Dell U2723QE");
        assert_eq!(mons[0].width, 2560);
        assert_eq!(mons[0].height, 1440);
        assert_eq!(mons[0].x, 0);
        assert_eq!(mons[0].y, 0);
        assert_eq!(mons[0].refresh_hz, 144);
        assert_eq!(mons[0].scale, 1.25);
        assert!(mons[0].primary);

        // Secondary monitor mon-2 (scale < 1.0 clamped to 1.0)
        assert_eq!(mons[1].id, "mon-2");
        assert_eq!(mons[1].native_id, "HDMI-A-1");
        assert_eq!(mons[1].name, "LG UltraGear 27");
        assert_eq!(mons[1].width, 1920);
        assert_eq!(mons[1].height, 1080);
        assert_eq!(mons[1].x, 2560);
        assert_eq!(mons[1].y, 180);
        assert_eq!(mons[1].refresh_hz, 120);
        assert_eq!(mons[1].scale, 1.0);
        assert!(!mons[1].primary);

        // No priority == 1 promotes first enabled output and falls back to active mode size + native name
        let no_priority = r#"{
            "outputs": [
                {
                    "name": "DP-4",
                    "connected": true,
                    "enabled": true,
                    "priority": 2,
                    "pos": { "x": 0, "y": 0 },
                    "scale": 1.5,
                    "currentModeId": 7,
                    "modes": [
                        { "id": 7, "refreshRate": 60.0, "size": { "width": 3840, "height": 2160 } }
                    ]
                }
            ]
        }"#;
        let fallback_mons = parse_kscreen_doctor_json(no_priority).unwrap();
        assert_eq!(fallback_mons.len(), 1);
        assert_eq!(fallback_mons[0].id, "mon-1");
        assert_eq!(fallback_mons[0].native_id, "DP-4");
        assert_eq!(fallback_mons[0].name, "DP-4");
        assert_eq!(fallback_mons[0].width, 3840);
        assert_eq!(fallback_mons[0].height, 2160);
        assert_eq!(fallback_mons[0].refresh_hz, 60);
        assert_eq!(fallback_mons[0].scale, 1.5);
        assert!(fallback_mons[0].primary);

        // Empty headless KDE output
        let empty = parse_kscreen_doctor_json(r#"{ "outputs": [] }"#).unwrap();
        assert!(empty.is_empty());

        // Malformed JSON returns Err
        assert!(parse_kscreen_doctor_json("{not json").is_err());
    }

    #[test]
    fn build_spectacle_capture_args_formats_background_fullscreen_output() {
        assert_eq!(
            build_spectacle_capture_args("/tmp/s2-capture.ppm"),
            vec!["-b", "-n", "-f", "-o", "/tmp/s2-capture.ppm"]
        );
        assert_eq!(
            build_spectacle_capture_args("/tmp/s2-capture.png"),
            vec!["-b", "-n", "-f", "-o", "/tmp/s2-capture.png"]
        );
    }

    #[test]
    fn display_session_socket_and_crop_helpers_are_deterministic() {
        let proc_status = "Name:\ts2\nUmask:\t0022\nUid:\t1000\t1001\t1001\t1001\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_effective_uid_from_proc_status(proc_status), Some(1001));
        assert_eq!(parse_effective_uid_from_proc_status("Name:\ts2\n"), None);

        assert!(is_wayland_socket_name("wayland-0"));
        assert!(is_wayland_socket_name("wayland-1"));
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
        );
        assert_eq!(
            preserved,
            vec![
                ("DISPLAY", ":0".to_owned()),
                ("XDG_RUNTIME_DIR", "/run/user/1000".to_owned()),
            ]
        );
    }

    #[test]
    fn parse_mutter_display_config_parses_bluefin_single_and_multi_monitor() {
        // Exact real Bluefin 44 / GNOME Wayland `GetCurrentState` output:
        let bluefin_single = r#"(uint32 1, [(('HDMI-1', 'GWY', 'KX2153', 'C3AAA0018511'), [('1920x1080@60.000', 1920, 1080, 60.0, 1.0, [1.0, 1.25, 1.3333333730697632, 1.5, 1.6666666269302368, 2.0], {'is-current': <true>, 'is-preferred': <true>}), ('1280x720@60.000', 1280, 720, 60.0, 1.0, [1.0], @a{sv} {})], {'is-builtin': <false>, 'display-name': <'Gateway 2000 22"'>, 'is-underscanning': <false>})], [(0, 0, 1.0, uint32 0, true, [('HDMI-1', 'GWY', 'KX2153', 'C3AAA0018511')], @a{sv} {})], {'layout-mode': <uint32 1>, 'supports-mirroring': <true>})"#;

        let single = parse_mutter_display_config(bluefin_single);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].id, "mon-1");
        assert_eq!(single[0].native_id, "HDMI-1");
        assert_eq!(single[0].name, "Gateway 2000 22\"");
        assert_eq!(single[0].width, 1920);
        assert_eq!(single[0].height, 1080);
        assert_eq!(single[0].x, 0);
        assert_eq!(single[0].y, 0);
        assert_eq!(single[0].refresh_hz, 60);
        assert_eq!(single[0].scale, 1.0);
        assert!(single[0].primary);

        // Multi-monitor with fractional scaling, negative/positive offsets, vendor+product fallback,
        // and an inactive monitor (no `'is-current': <true>`) that must be skipped.
        let multi_raw = r#"(uint32 4, [
            (('eDP-1', 'SDC', '0x4161', '0x00000000'), [
                ('2880x1800@120.000', 2880, 1800, 119.998, 2.0, [1.0, 1.5, 2.0], {'is-current': <true>, 'is-preferred': <true>}),
                ('1920x1200@60.000', 1920, 1200, 60.0, 1.0, [1.0], @a{sv} {})
            ], {'is-builtin': <true>, 'display-name': <'Built-in display'>}),
            (('DP-2', 'DEL', 'DELL U2723QE', 'C3AAA0099999'), [
                ('3840x2160@59.997', 3840, 2160, 59.997, 1.5, [1.0, 1.25, 1.5, 2.0], {'is-current': <true>})
            ], {'is-builtin': <false>}),
            (('HDMI-2', 'SAM', 'SyncMaster', 'XYZ'), [
                ('1920x1080@60.000', 1920, 1080, 60.0, 1.0, [1.0], {'is-preferred': <true>})
            ], {'is-builtin': <false>, 'display-name': <'Disabled Screen'>})
        ], [
            (1920, 0, 1.5, uint32 0, true, [('DP-2', 'DEL', 'DELL U2723QE', 'C3AAA0099999')], @a{sv} {}),
            (-1440, 180, 1.25, uint32 0, false, [('eDP-1', 'SDC', '0x4161', '0x00000000')], @a{sv} {})
        ], {'layout-mode': <uint32 1>})"#;

        let multi = parse_mutter_display_config(multi_raw);
        assert_eq!(multi.len(), 2, "inactive monitors without is-current must be skipped");

        // Primary monitor (`DP-2`) sorted first as `mon-1`, falling back to `vendor + product`.
        assert_eq!(multi[0].id, "mon-1");
        assert_eq!(multi[0].native_id, "DP-2");
        assert_eq!(multi[0].name, "DEL DELL U2723QE");
        assert_eq!(multi[0].width, 3840);
        assert_eq!(multi[0].height, 2160);
        assert_eq!(multi[0].x, 1920);
        assert_eq!(multi[0].y, 0);
        assert_eq!(multi[0].refresh_hz, 60);
        assert_eq!(multi[0].scale, 1.5);
        assert!(multi[0].primary);

        // Secondary monitor (`eDP-1`) at negative offset with 1.25 fractional scale & 120Hz.
        assert_eq!(multi[1].id, "mon-2");
        assert_eq!(multi[1].native_id, "eDP-1");
        assert_eq!(multi[1].name, "Built-in display");
        assert_eq!(multi[1].width, 2880);
        assert_eq!(multi[1].height, 1800);
        assert_eq!(multi[1].x, -1440);
        assert_eq!(multi[1].y, 180);
        assert_eq!(multi[1].refresh_hz, 120);
        assert_eq!(multi[1].scale, 1.25);
        assert!(!multi[1].primary);

        // Malformed/empty input returns empty Vec cleanly.
        assert!(parse_mutter_display_config("").is_empty());
        assert!(parse_mutter_display_config("Error: GDBus.Error").is_empty());
    }

    #[test]
    fn parse_portal_screenshot_uri_extracts_and_decodes_file_uri() {
        // Plain path without percent-encoding
        let plain = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_0: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <'file:///home/leo/Pictures/Screenshot.png'>})";
        assert_eq!(
            parse_portal_screenshot_uri(plain).as_deref(),
            Some("/home/leo/Pictures/Screenshot.png")
        );

        // Path with `%20` spaces and UTF-8 percent-encoding
        let encoded = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_1: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <'file:///home/leo/Pictures/Screenshot%20from%202026-04-19%2012-34-56.png'>})";
        assert_eq!(
            parse_portal_screenshot_uri(encoded).as_deref(),
            Some("/home/leo/Pictures/Screenshot from 2026-04-19 12-34-56.png")
        );

        // Double-quoted GVariant string when filename contains an apostrophe
        let quoted = r#"/org/freedesktop/portal/desktop/request/1_245/s2_9001_2: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <"file:///home/leo/Leo's%20Shots/cap.png">})"#;
        assert_eq!(
            parse_portal_screenshot_uri(quoted).as_deref(),
            Some("/home/leo/Leo's Shots/cap.png")
        );

        // Cancelled response (status != 0), missing URI, non-file URI, and unrelated monitor lines
        let cancelled = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_3: org.freedesktop.portal.Request.Response (uint32 1, @a{sv} {})";
        assert_eq!(parse_portal_screenshot_uri(cancelled), None);

        let non_file = "/org/freedesktop/portal/desktop/request/1_245/s2_9001_4: org.freedesktop.portal.Request.Response (uint32 0, {'uri': <'https://example.com/a.png'>})";
        assert_eq!(parse_portal_screenshot_uri(non_file), None);

        assert_eq!(
            parse_portal_screenshot_uri(
                "Monitoring signals from all objects owned by org.freedesktop.portal.Desktop"
            ),
            None
        );
        assert_eq!(
            parse_portal_screenshot_uri(
                "The name org.freedesktop.portal.Desktop is owned by :1.52"
            ),
            None
        );
        assert_eq!(parse_portal_screenshot_uri(""), None);
    }

    #[test]
    fn parse_dbus_unix_socket_path_handles_standard_guid_percent_encoded_lists_and_ignores_others() {
        assert_eq!(
            dbus_portal::parse_dbus_unix_socket_path("unix:path=/run/user/1000/bus"),
            Some(PathBuf::from("/run/user/1000/bus"))
        );
        assert_eq!(
            dbus_portal::parse_dbus_unix_socket_path(
                "unix:path=/run/user/1000/bus,guid=0123456789abcdef0123456789abcdef"
            ),
            Some(PathBuf::from("/run/user/1000/bus"))
        );
        assert_eq!(
            dbus_portal::parse_dbus_unix_socket_path(
                "unix:guid=abc,path=/tmp/my%20session%2Fbus"
            ),
            Some(PathBuf::from("/tmp/my session/bus"))
        );
        assert_eq!(
            dbus_portal::parse_dbus_unix_socket_path(
                "tcp:host=127.0.0.1,port=9999;unix:abstract=/tmp/dbus-abs;unix:path=/run/user/1001/bus,guid=ff"
            ),
            Some(PathBuf::from("/run/user/1001/bus"))
        );
        assert_eq!(
            dbus_portal::parse_dbus_unix_socket_path("unix:abstract=/tmp/dbus-abc"),
            None
        );
        assert_eq!(
            dbus_portal::parse_dbus_unix_socket_path("tcp:host=127.0.0.1,port=1234"),
            None
        );
        assert_eq!(dbus_portal::parse_dbus_unix_socket_path("unix:path="), None);
        assert_eq!(dbus_portal::parse_dbus_unix_socket_path(""), None);
    }

    #[test]
    fn encode_dbus_external_auth_encodes_ascii_decimal_uid_as_hex() {
        assert_eq!(
            dbus_portal::encode_dbus_external_auth(1000),
            b"\0AUTH EXTERNAL 31303030\r\n"
        );
        assert_eq!(
            dbus_portal::encode_dbus_external_auth(0),
            b"\0AUTH EXTERNAL 30\r\n"
        );
        assert_eq!(
            dbus_portal::encode_dbus_external_auth(42),
            b"\0AUTH EXTERNAL 3432\r\n"
        );
    }

    #[test]
    fn build_portal_screenshot_call_frames_and_aligns_wire_protocol_v1_cleanly() {
        let hello = dbus_portal::build_dbus_hello_call(1);
        let parsed_hello = dbus_portal::parse_dbus_message(&hello).unwrap();
        assert_eq!(parsed_hello.endian, dbus_portal::Endian::Little);
        assert_eq!(parsed_hello.msg_type, dbus_portal::MSG_TYPE_METHOD_CALL);
        assert_eq!(parsed_hello.serial, 1);
        assert_eq!(parsed_hello.path.as_deref(), Some("/org/freedesktop/DBus"));
        assert_eq!(
            parsed_hello.interface.as_deref(),
            Some("org.freedesktop.DBus")
        );
        assert_eq!(parsed_hello.member.as_deref(), Some("Hello"));
        assert!(parsed_hello.body.is_empty());

        let rule = "type='signal',interface='org.freedesktop.portal.Request',member='Response'";
        let add_match = dbus_portal::build_dbus_add_match_call(2, rule);
        let parsed_match = dbus_portal::parse_dbus_message(&add_match).unwrap();
        assert_eq!(parsed_match.serial, 2);
        assert_eq!(parsed_match.member.as_deref(), Some("AddMatch"));
        assert_eq!(parsed_match.signature.as_deref(), Some("s"));
        assert_eq!(
            dbus_portal::parse_object_path_body(&parsed_match.body, parsed_match.endian).unwrap(),
            rule
        );

        let token = "s2_4242_7";
        let frame = dbus_portal::build_portal_screenshot_call(3, token);
        // Header prefix sanity checks
        assert_eq!(frame[0], b'l');
        assert_eq!(frame[1], dbus_portal::MSG_TYPE_METHOD_CALL);
        assert_eq!(frame[2], 0);
        assert_eq!(frame[3], 1);

        let fields_len = u32::from_le_bytes([frame[12], frame[13], frame[14], frame[15]]) as usize;
        let body_len = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize;
        let header_end = (16 + fields_len).next_multiple_of(8);
        assert_eq!(header_end % 8, 0);
        assert_eq!(frame.len(), header_end + body_len);

        let parsed = dbus_portal::parse_dbus_message(&frame).unwrap();
        assert_eq!(parsed.serial, 3);
        assert_eq!(
            parsed.path.as_deref(),
            Some("/org/freedesktop/portal/desktop")
        );
        assert_eq!(
            parsed.interface.as_deref(),
            Some("org.freedesktop.portal.Screenshot")
        );
        assert_eq!(parsed.member.as_deref(), Some("Screenshot"));
        assert_eq!(parsed.signature.as_deref(), Some("sa{sv}"));

        // Verify exact body alignment: "" (5 bytes) + 3 pad + u32 array_len (4 bytes) + 4 pad (align 8)
        let body = &parsed.body;
        assert_eq!(&body[0..5], &[0, 0, 0, 0, 0]);
        assert_eq!(&body[5..8], &[0, 0, 0]);
        let dict_len = u32::from_le_bytes([body[8], body[9], body[10], body[11]]) as usize;
        assert_eq!(&body[12..16], &[0, 0, 0, 0]);
        assert_eq!(16 + dict_len, body.len());

        // Entry 1 at offset 16: "interactive" => bool(false)
        assert_eq!(
            u32::from_le_bytes([body[16], body[17], body[18], body[19]]),
            11
        );
        assert_eq!(&body[20..32], b"interactive\0");
        assert_eq!(&body[32..36], &[1, b'b', 0, 0]);
        assert_eq!(&body[36..40], &[0, 0, 0, 0]);

        // Entry 2 at offset 40 (8-byte aligned): "handle_token" => string(token)
        assert_eq!(
            u32::from_le_bytes([body[40], body[41], body[42], body[43]]),
            12
        );
        assert_eq!(&body[44..57], b"handle_token\0");
        assert_eq!(&body[57..60], &[1, b's', 0]);
        assert_eq!(
            u32::from_le_bytes([body[60], body[61], body[62], body[63]]) as usize,
            token.len()
        );
        assert_eq!(&body[64..64 + token.len()], token.as_bytes());
        assert_eq!(body[64 + token.len()], 0);
    }

    #[test]
    fn parse_dbus_message_header_and_body_handles_le_be_bluefin_response_and_errors() {
        // 1. Exact real Bluefin 44 `org.freedesktop.portal.Request.Response` payload (LE):
        let bluefin_body: &[u8] = b"\x00\x00\x00\x00@\x00\x00\x00\x03\x00\x00\x00uri\x00\x01s\x00\x00/\x00\x00\x00file:///var/home/test/Pictures/Screenshot-5.png\x00";
        assert_eq!(
            dbus_portal::parse_portal_response_body(bluefin_body, dbus_portal::Endian::Little)
                .unwrap(),
            "/var/home/test/Pictures/Screenshot-5.png"
        );

        // Wrap that exact Bluefin body into a full LE D-Bus SIGNAL message and read via `read_dbus_message`
        let mut le_signal = Vec::new();
        le_signal.extend_from_slice(&[b'l', dbus_portal::MSG_TYPE_SIGNAL, 0, 1]);
        le_signal.extend_from_slice(&(bluefin_body.len() as u32).to_le_bytes());
        le_signal.extend_from_slice(&42u32.to_le_bytes());
        le_signal.extend_from_slice(&0u32.to_le_bytes()); // fields_len placeholder
        let push_le_field = |buf: &mut Vec<u8>, code: u8, sig: u8, val: &str| {
            let pad = (8 - (buf.len() % 8)) % 8;
            buf.resize(buf.len() + pad, 0);
            buf.extend_from_slice(&[code, 1, sig, 0]);
            if sig == b'g' {
                buf.push(val.len() as u8);
                buf.extend_from_slice(val.as_bytes());
                buf.push(0);
            } else {
                buf.extend_from_slice(&(val.len() as u32).to_le_bytes());
                buf.extend_from_slice(val.as_bytes());
                buf.push(0);
            }
        };
        push_le_field(
            &mut le_signal,
            1,
            b'o',
            "/org/freedesktop/portal/desktop/request/1_175/s2_123_0",
        );
        push_le_field(&mut le_signal, 2, b's', "org.freedesktop.portal.Request");
        push_le_field(&mut le_signal, 3, b's', "Response");
        push_le_field(&mut le_signal, 7, b's', ":1.52");
        push_le_field(&mut le_signal, 8, b'g', "ua{sv}");
        let le_fields_len = (le_signal.len() - 16) as u32;
        le_signal[12..16].copy_from_slice(&le_fields_len.to_le_bytes());
        let pad = (8 - (le_signal.len() % 8)) % 8;
        le_signal.resize(le_signal.len() + pad, 0);
        le_signal.extend_from_slice(bluefin_body);

        let mut cursor = std::io::Cursor::new(&le_signal);
        let msg = dbus_portal::read_dbus_message(&mut cursor).unwrap();
        assert_eq!(msg.endian, dbus_portal::Endian::Little);
        assert_eq!(msg.msg_type, dbus_portal::MSG_TYPE_SIGNAL);
        assert_eq!(msg.serial, 42);
        assert_eq!(
            msg.path.as_deref(),
            Some("/org/freedesktop/portal/desktop/request/1_175/s2_123_0")
        );
        assert_eq!(
            msg.interface.as_deref(),
            Some("org.freedesktop.portal.Request")
        );
        assert_eq!(msg.member.as_deref(), Some("Response"));
        assert_eq!(msg.signature.as_deref(), Some("ua{sv}"));
        assert_eq!(msg.body, bluefin_body);
        assert_eq!(
            dbus_portal::parse_portal_response_body(&msg.body, msg.endian).unwrap(),
            "/var/home/test/Pictures/Screenshot-5.png"
        );

        // 2. Big-endian ('B') D-Bus SIGNAL with a preceding non-URI dict entry + percent-encoded URI
        let mut be_body = Vec::new();
        be_body.extend_from_slice(&0u32.to_be_bytes()); // response_code = 0
        be_body.extend_from_slice(&0u32.to_be_bytes()); // array_len placeholder (offset 4..8; next is 8)
        // Entry 1 (offset 8): "color" => variant(u32, 0x12345678)
        be_body.extend_from_slice(&5u32.to_be_bytes());
        be_body.extend_from_slice(b"color\0");
        be_body.extend_from_slice(&[1, b'u', 0]);
        while be_body.len() % 4 != 0 {
            be_body.push(0);
        }
        be_body.extend_from_slice(&0x1234_5678u32.to_be_bytes());
        // Entry 2 (8-byte aligned): "uri" => variant(string, "file:///home/leo/My%20Shot.png")
        while be_body.len() % 8 != 0 {
            be_body.push(0);
        }
        let be_uri = "file:///home/leo/My%20Shot.png";
        be_body.extend_from_slice(&3u32.to_be_bytes());
        be_body.extend_from_slice(b"uri\0");
        be_body.extend_from_slice(&[1, b's', 0]);
        while be_body.len() % 4 != 0 {
            be_body.push(0);
        }
        be_body.extend_from_slice(&(be_uri.len() as u32).to_be_bytes());
        be_body.extend_from_slice(be_uri.as_bytes());
        be_body.push(0);
        let be_dict_len = (be_body.len() - 8) as u32;
        be_body[4..8].copy_from_slice(&be_dict_len.to_be_bytes());

        let mut be_msg = Vec::new();
        be_msg.extend_from_slice(&[b'B', dbus_portal::MSG_TYPE_METHOD_RETURN, 0, 1]);
        be_msg.extend_from_slice(&(be_body.len() as u32).to_be_bytes());
        be_msg.extend_from_slice(&99u32.to_be_bytes());
        be_msg.extend_from_slice(&0u32.to_be_bytes()); // fields_len placeholder
        // Field 5 (REPLY_SERIAL = 3)
        be_msg.extend_from_slice(&[5, 1, b'u', 0]);
        be_msg.extend_from_slice(&3u32.to_be_bytes());
        // Field 2 (INTERFACE)
        be_msg.extend_from_slice(&[2, 1, b's', 0]);
        let iface = "org.freedesktop.portal.Request";
        be_msg.extend_from_slice(&(iface.len() as u32).to_be_bytes());
        be_msg.extend_from_slice(iface.as_bytes());
        be_msg.push(0);
        let be_fields_len = (be_msg.len() - 16) as u32;
        be_msg[12..16].copy_from_slice(&be_fields_len.to_be_bytes());
        while be_msg.len() % 8 != 0 {
            be_msg.push(0);
        }
        be_msg.extend_from_slice(&be_body);

        let parsed_be = dbus_portal::parse_dbus_message(&be_msg).unwrap();
        assert_eq!(parsed_be.endian, dbus_portal::Endian::Big);
        assert_eq!(parsed_be.msg_type, dbus_portal::MSG_TYPE_METHOD_RETURN);
        assert_eq!(parsed_be.reply_serial, Some(3));
        assert_eq!(
            dbus_portal::parse_portal_response_body(&parsed_be.body, parsed_be.endian).unwrap(),
            "/home/leo/My Shot.png"
        );

        // 3. Reject non-zero portal response codes (1 = cancelled, 2 = error)
        let mut cancelled_body = Vec::new();
        cancelled_body.extend_from_slice(&1u32.to_le_bytes());
        cancelled_body.extend_from_slice(&0u32.to_le_bytes());
        let cancel_err =
            dbus_portal::parse_portal_response_body(&cancelled_body, dbus_portal::Endian::Little)
                .unwrap_err();
        assert!(
            cancel_err.contains("cancelled/denied") && cancel_err.contains("code 1"),
            "unexpected cancel error: {cancel_err}"
        );

        let mut denied_body = Vec::new();
        denied_body.extend_from_slice(&2u32.to_be_bytes());
        denied_body.extend_from_slice(&0u32.to_be_bytes());
        let denied_err =
            dbus_portal::parse_portal_response_body(&denied_body, dbus_portal::Endian::Big)
                .unwrap_err();
        assert!(
            denied_err.contains("code 2"),
            "unexpected denied error: {denied_err}"
        );

        // 4. Reject oversized message (> 1 MiB) before allocation
        let mut oversized = [0u8; 16];
        oversized[0] = b'l';
        oversized[1] = dbus_portal::MSG_TYPE_SIGNAL;
        oversized[3] = 1;
        oversized[4..8].copy_from_slice(&(2 * 1024 * 1024u32).to_le_bytes());
        let mut oversized_cursor = std::io::Cursor::new(&oversized[..]);
        let size_err = dbus_portal::read_dbus_message(&mut oversized_cursor).unwrap_err();
        assert!(
            size_err.contains("limit"),
            "expected size limit error, got: {size_err}"
        );

        // 5. D-Bus ERROR reply formatting
        let mut err_body = Vec::new();
        let detail = "Portal service unavailable";
        err_body.extend_from_slice(&(detail.len() as u32).to_le_bytes());
        err_body.extend_from_slice(detail.as_bytes());
        err_body.push(0);
        let err_msg = dbus_portal::DbusMessage {
            endian: dbus_portal::Endian::Little,
            msg_type: dbus_portal::MSG_TYPE_ERROR,
            serial: 7,
            reply_serial: Some(3),
            path: None,
            interface: None,
            member: None,
            error_name: Some("org.freedesktop.DBus.Error.ServiceUnknown".into()),
            signature: Some("s".into()),
            body: err_body,
        };
        assert_eq!(
            dbus_portal::format_dbus_error(&err_msg),
            "org.freedesktop.DBus.Error.ServiceUnknown: Portal service unavailable"
        );
    }
}
