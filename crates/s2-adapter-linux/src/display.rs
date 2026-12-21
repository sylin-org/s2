use crate::namespaces::{
    CachedProbe, LinuxNamespaceProbe, capability_unavailable, command_in_path, non_empty_env,
    resolve_probe, run_cmd_capture_bounded,
};
use s2_engine::S2Error;
use s2_engine::display::{EncodedDisplayImage, RawDisplayImage, resize_rgb_aspect, rgb_to_gray};
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayMonitorRecord};
use serde::Deserialize;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const MONITOR_QUERY_TIMEOUT: Duration = Duration::from_secs(3);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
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

/// Returns `true` when the current process environment advertises a graphical display session
/// (`WAYLAND_DISPLAY` or `DISPLAY` is set and non-empty).
pub fn has_graphical_session() -> bool {
    non_empty_env("WAYLAND_DISPLAY").is_some() || non_empty_env("DISPLAY").is_some()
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
// PURE-RUST MONITOR PARSERS (HYPRCTL / WLR-RANDR / XRANDR)
// ============================================================================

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
            && let Ok(out) = run_cmd_capture_bounded(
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

        if command_in_path("wlr-randr")
            && let Ok(out) = run_cmd_capture_bounded(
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

        // XWayland fallback when Wayland compositor exposes displays via xrandr.
        if probe.x11
            && command_in_path("xrandr")
            && let Ok(out) = run_cmd_capture_bounded(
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
        && let Ok(out) = run_cmd_capture_bounded(
            "xrandr",
            &["--query"],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        )
        && out.success
    {
        let text = String::from_utf8_lossy(&out.stdout);
        return parse_xrandr_output(&text);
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

fn capture_wayland_grim(
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let owned_args = build_grim_args(monitor);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_cmd_capture_bounded("grim", &arg_refs, CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES)?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`grim` failed: {}", stderr.trim()));
    }
    parse_ppm_p6(&out.stdout)
}

fn capture_x11_import(
    monitor: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let owned_args = build_imagemagick_import_args(monitor);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_cmd_capture_bounded("import", &arg_refs, CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES)?;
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
    let out = run_cmd_capture_bounded("ffmpeg", &arg_refs, CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES)?;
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
        Some(id) => format!("system.display.monitors/{id}.screenshot"),
        None => "system.display.screenshot".into(),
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
        if !command_in_path("grim") {
            return Err(capability_unavailable(
                &probe,
                host,
                &namespace,
                "Wayland screenshot capture requires `grim` in PATH (install e.g. `sudo pacman -S grim` or `sudo apt install grim`)",
            ));
        }
        capture_wayland_grim(target).map_err(S2Error::Adapter)?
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

        let display_env = non_empty_env("DISPLAY").unwrap_or_else(|| ":0.0".to_owned());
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
                assert_eq!(namespace, "system.display.screenshot");
                assert!(
                    reason.contains("headless") && reason.contains("WAYLAND_DISPLAY"),
                    "unexpected headless reason: {reason}"
                );
                assert!(siblings.iter().any(|s| s == "system.clock"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // Per-monitor screenshot also returns CapabilityUnavailable with keyed namespace
        let keyed_err = headless
            .capture_display_screenshot(Some("mon-1"), DisplayCaptureOptions::preview())
            .unwrap_err();
        match keyed_err {
            S2Error::CapabilityUnavailable { namespace, .. } => {
                assert_eq!(namespace, "system.display.monitors/mon-1.screenshot");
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
}
