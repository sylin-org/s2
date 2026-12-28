//! Pop!_OS COSMIC desktop sub-adapter:
//! - Monitor enumeration via `cosmic-randr list`
//! - Screenshot capture via `cosmic-screenshot` (in-process pure-Rust PNG decode) with
//!   pure-Rust D-Bus `xdg-desktop-portal` fallback
//! - Native COSMIC appearance read/write via layered pure-Rust `cosmic-config` RON files
//!   (`~/.config/cosmic/<app>/v1/<key>` -> `/usr/share/cosmic/<app>/v1/<key>`)

use super::dbus_portal;
use super::{
    CAPTURE_TIMEOUT, LinuxDesktopAdapter, MAX_MONITOR_TEXT_BYTES, MONITOR_QUERY_TIMEOUT,
    finalize_monitors, maybe_crop_to_monitor, run_display_cmd, sanitize_refresh_hz, sanitize_scale,
    strip_file_uri,
};
use crate::command::{command_in_path, non_empty_env};
use crate::probe::{AppearanceBackend, LinuxNamespaceProbe};
use s2_engine::S2Error;
use s2_spec::DisplayMonitorRecord;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const COSMIC_THEME_MODE_APP: &str = "com.system76.CosmicTheme.Mode";
const COSMIC_THEME_DARK_APP: &str = "com.system76.CosmicTheme.Dark";
const COSMIC_THEME_LIGHT_APP: &str = "com.system76.CosmicTheme.Light";
const COSMIC_BACKGROUND_APP: &str = "com.system76.CosmicBackground";
const SYSTEM_COSMIC_CONFIG_ROOT: &str = "/usr/share/cosmic";

/// Pop!_OS COSMIC desktop sub-adapter (`cosmic-randr` + `cosmic-screenshot` + `cosmic-config`).
pub struct CosmicDesktopAdapter;

// ============================================================================
// MONITOR ENUMERATION (`cosmic-randr list`)
// ============================================================================

fn strip_ansi_csi(input: &str) -> Cow<'_, str> {
    if !input.as_bytes().contains(&0x1B) {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B && bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            while i < bytes.len() {
                let b = bytes[i];
                i += 1;
                if (0x40..=0x7E).contains(&b) {
                    break;
                }
            }
        } else {
            let ch = input[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Cow::Owned(out)
}

#[derive(Default)]
struct PendingCosmicMonitor {
    native_id: String,
    enabled: bool,
    make: String,
    model: String,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    refresh_hz: u32,
    scale: f64,
    primary: bool,
    in_modes: bool,
}

impl PendingCosmicMonitor {
    fn new(native_id: String, enabled: bool) -> Self {
        Self {
            native_id,
            enabled,
            scale: 1.0,
            ..Self::default()
        }
    }

    fn into_record(self) -> Option<DisplayMonitorRecord> {
        if !self.enabled || self.native_id.is_empty() || self.width == 0 || self.height == 0 {
            return None;
        }
        let make = self.make.trim();
        let model = self.model.trim();
        let name = if !make.is_empty() && !model.is_empty() {
            format!("{make} {model}")
        } else if !model.is_empty() {
            model.to_owned()
        } else if !make.is_empty() {
            make.to_owned()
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
            primary: self.primary,
        })
    }
}

fn parse_cosmic_mode_line(line: &str) -> Option<(u32, u32, u32)> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("(current)") {
        return None;
    }

    let tokens: Vec<&str> = line.split_whitespace().collect();
    let res_tok = tokens.first()?;
    let (w_str, h_str) = res_tok.split_once('x')?;
    let width: u32 = w_str.parse().ok()?;
    let height: u32 = h_str.parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }

    let mut refresh_hz = 0u32;
    for pair in tokens.windows(2) {
        if pair[1].eq_ignore_ascii_case("hz") {
            let rate_tok = pair[0].trim_start_matches('@');
            if let Ok(hz) = rate_tok.parse::<f64>() {
                refresh_hz = sanitize_refresh_hz(hz);
                break;
            }
        }
    }

    Some((width, height, refresh_hz))
}

fn parse_cosmic_position(raw: &str) -> Option<(i32, i32)> {
    let (x_str, y_str) = raw.split_once(',')?;
    let x: i32 = x_str.trim().parse().ok()?;
    let y: i32 = y_str.trim().parse().ok()?;
    Some((x, y))
}

fn parse_cosmic_scale(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if let Some(pct_str) = trimmed.strip_suffix('%') {
        let pct: f64 = pct_str.trim().parse().ok()?;
        Some(sanitize_scale(pct / 100.0))
    } else {
        let val: f64 = trimmed.parse().ok()?;
        Some(sanitize_scale(val))
    }
}

/// Parses `cosmic-randr list` text output into deterministic [`DisplayMonitorRecord`]s.
///
/// Skips outputs marked `(disabled)`, resolves human-readable names from `Make` + `Model`
/// (falling back to connector name), extracts `(current)` mode geometry and refresh rate,
/// and sorts primary first with deterministic `mon-1`, `mon-2`, ... IDs.
pub fn parse_cosmic_randr_list(output: &str) -> Vec<DisplayMonitorRecord> {
    let mut monitors = Vec::new();
    let mut current: Option<PendingCosmicMonitor> = None;

    for raw_line in output.lines() {
        let clean = strip_ansi_csi(raw_line);
        let line = clean.as_ref();
        if line.trim().is_empty() {
            continue;
        }

        let is_indented = line.starts_with([' ', '\t']);
        if !is_indented {
            if let Some(prev) = current.take()
                && let Some(rec) = prev.into_record()
            {
                monitors.push(rec);
            }

            let trimmed = line.trim();
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let Some(connector) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let rest_low = parts.next().unwrap_or("").to_ascii_lowercase();
            let enabled = if rest_low.contains("(disabled)") {
                false
            } else if rest_low.contains("(enabled)") {
                true
            } else {
                continue;
            };

            current = Some(PendingCosmicMonitor::new(connector.to_owned(), enabled));
            continue;
        }

        let Some(mon) = current.as_mut() else {
            continue;
        };
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("modes:") {
            mon.in_modes = true;
            continue;
        }

        if mon.in_modes {
            if let Some((w, h, hz)) = parse_cosmic_mode_line(trimmed) {
                mon.width = w;
                mon.height = h;
                mon.refresh_hz = hz;
                continue;
            }
            // Stay in modes section for non-current mode lines (e.g. `1680x1050 @ 59.883 Hz`).
            if !trimmed.contains(':') {
                continue;
            }
            mon.in_modes = false;
        }

        if let Some((key, val)) = trimmed.split_once(':') {
            let key_low = key.trim().to_ascii_lowercase();
            let val_trimmed = val.trim();
            match key_low.as_str() {
                "make" => mon.make = val_trimmed.to_owned(),
                "model" => mon.model = val_trimmed.to_owned(),
                "position" => {
                    if let Some((x, y)) = parse_cosmic_position(val_trimmed) {
                        mon.x = x;
                        mon.y = y;
                    }
                }
                "scale" => {
                    if let Some(scale) = parse_cosmic_scale(val_trimmed) {
                        mon.scale = scale;
                    }
                }
                "xwayland primary" => {
                    mon.primary = val_trimmed.eq_ignore_ascii_case("true");
                }
                _ => {}
            }
        }
    }

    if let Some(last) = current.take()
        && let Some(rec) = last.into_record()
    {
        monitors.push(rec);
    }

    finalize_monitors(monitors)
}

// ============================================================================
// SCREENSHOT CAPTURE (`cosmic-screenshot` + D-Bus portal fallback)
// ============================================================================

struct TempCaptureDir {
    path: PathBuf,
}

impl TempCaptureDir {
    fn create() -> Result<Self, S2Error> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("s2-cosmic-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&path).map_err(|e| {
            S2Error::Adapter(format!(
                "failed to create temporary COSMIC capture directory `{}`: {e}",
                path.display()
            ))
        })?;
        Ok(Self { path })
    }

    fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempCaptureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Builds non-interactive `cosmic-screenshot` CLI arguments saving into `save_dir`.
pub fn build_cosmic_screenshot_args(save_dir: &str) -> Vec<String> {
    vec![
        "--interactive=false".to_owned(),
        "--modal=false".to_owned(),
        "--notify=false".to_owned(),
        "--save-dir".to_owned(),
        save_dir.to_owned(),
    ]
}

/// Extracts the saved screenshot path printed to stdout by `cosmic-screenshot`.
pub fn parse_cosmic_screenshot_stdout_path(stdout: &str) -> Option<PathBuf> {
    let mut fallback_line: Option<String> = None;
    let mut best_png: Option<String> = None;

    for raw in stdout.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = strip_file_uri(trimmed);
        if cleaned.to_ascii_lowercase().ends_with(".png") {
            best_png = Some(cleaned);
        } else if cleaned.starts_with('/') {
            fallback_line = Some(cleaned);
        }
    }

    best_png.or(fallback_line).map(PathBuf::from)
}

fn find_newest_png_in_dir(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut candidates: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_png = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"));
        if !is_png {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(UNIX_EPOCH);
        let name = entry.file_name().to_string_lossy().into_owned();
        candidates.push((mtime, name, path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    candidates.into_iter().next().map(|(_, _, path)| path)
}

fn capture_cosmic_screenshot(
    host: &str,
    monitors: &[DisplayMonitorRecord],
    target: Option<&DisplayMonitorRecord>,
) -> Result<(u32, u32, Vec<u8>), S2Error> {
    let tmp_dir = TempCaptureDir::create()?;
    let save_dir_str = tmp_dir.path_str();
    let owned_args = build_cosmic_screenshot_args(&save_dir_str);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();

    let out = run_display_cmd("cosmic-screenshot", &arg_refs, CAPTURE_TIMEOUT, 64 * 1024)
        .map_err(S2Error::Adapter)?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(S2Error::Adapter(format!(
            "`cosmic-screenshot` failed: {}",
            stderr.trim()
        )));
    }

    let stdout_text = String::from_utf8_lossy(&out.stdout);
    let png_path = parse_cosmic_screenshot_stdout_path(&stdout_text)
        .filter(|p| p.is_file())
        .or_else(|| find_newest_png_in_dir(&tmp_dir.path))
        .ok_or_else(|| {
            S2Error::Adapter(format!(
                "`cosmic-screenshot` succeeded but produced no readable PNG in `{save_dir_str}`"
            ))
        })?;

    let media_probe = crate::media::probe_linux_media();
    let png_path_str = png_path.to_string_lossy().into_owned();
    let decoded = crate::media::decode_image_file_with_probe(media_probe, host, &png_path_str)?;

    // Drop immediately so the temporary capture directory is cleaned up right after decode.
    drop(tmp_dir);

    Ok(maybe_crop_to_monitor(
        (decoded.width, decoded.height, decoded.rgb),
        monitors,
        target,
    ))
}

// ============================================================================
// PURE-RUST COSMIC CONFIG (`cosmic-config` v1 RON) READER, PARSERS & WRITERS
// ============================================================================

fn current_home_dir() -> Option<PathBuf> {
    non_empty_env("HOME").map(PathBuf::from)
}

fn cosmic_user_config_path(home: &Path, app: &str, key: &str) -> PathBuf {
    home.join(".config")
        .join("cosmic")
        .join(app)
        .join("v1")
        .join(key)
}

fn cosmic_display_path(home: Option<&Path>, app: &str, key: &str) -> String {
    match home {
        Some(h) => cosmic_user_config_path(h, app, key)
            .to_string_lossy()
            .into_owned(),
        None => format!("~/.config/cosmic/{app}/v1/{key}"),
    }
}

/// Layered pure-Rust COSMIC config reader: checks `$HOME/.config/cosmic/<app>/v1/<key>`
/// first, falling back to `/usr/share/cosmic/<app>/v1/<key>`.
pub fn read_cosmic_config_file(home: Option<&Path>, app: &str, key: &str) -> Option<String> {
    if let Some(home_dir) = home {
        let user_path = cosmic_user_config_path(home_dir, app, key);
        if let Ok(contents) = fs::read_to_string(user_path) {
            return Some(contents);
        }
    }
    let system_path = Path::new(SYSTEM_COSMIC_CONFIG_ROOT)
        .join(app)
        .join("v1")
        .join(key);
    fs::read_to_string(system_path).ok()
}

/// Parses `com.system76.CosmicTheme.Mode/v1/is_dark` (`"true"` / `"false"`).
pub fn parse_cosmic_is_dark(raw: &str) -> Option<bool> {
    match raw.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn skip_ron_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            break;
        }
    }
    i
}

fn skip_ron_string(bytes: &[u8], mut i: usize) -> usize {
    if bytes.get(i) != Some(&b'"') {
        return i;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
        } else if bytes[i] == b'"' {
            return i + 1;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn trim_ron_value_end(src: &str, start: usize, end: usize) -> usize {
    let mut cur = start;
    let mut last_non_ws = start;
    let bytes = src.as_bytes();
    while cur < end {
        let next = skip_ron_ws_and_comments(bytes, cur);
        if next >= end {
            break;
        }
        cur = next;
        if bytes[cur] == b'"' {
            cur = skip_ron_string(bytes, cur).min(end);
            last_non_ws = cur;
        } else {
            cur += 1;
            last_non_ws = cur;
        }
    }
    last_non_ws
}

/// Locates the byte span `(start, end)` of the value for a named field (`field: <value>`)
/// at the top level of a RON struct (depth 1 if `src` is wrapped in `(...)`, depth 0 otherwise).
fn find_ron_field_value_span(src: &str, field: &str) -> Option<(usize, usize)> {
    let bytes = src.as_bytes();
    let field_bytes = field.as_bytes();
    let first = skip_ron_ws_and_comments(bytes, 0);
    let target_depth: usize = if bytes.get(first) == Some(&b'(') {
        1
    } else {
        0
    };

    let mut depth: usize = 0;
    let mut i = 0;
    while i < bytes.len() {
        let next = skip_ron_ws_and_comments(bytes, i);
        if next != i {
            i = next;
            continue;
        }
        let b = bytes[i];
        if b == b'"' {
            i = skip_ron_string(bytes, i);
            continue;
        }
        if matches!(b, b'(' | b'[' | b'{') {
            depth += 1;
            i += 1;
            continue;
        }
        if matches!(b, b')' | b']' | b'}') {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }

        if depth == target_depth
            && bytes[i..].starts_with(field_bytes)
            && (i == 0 || !is_ident_char(bytes[i - 1]))
            && !bytes
                .get(i + field_bytes.len())
                .copied()
                .is_some_and(is_ident_char)
        {
            let after_ident = skip_ron_ws_and_comments(bytes, i + field_bytes.len());
            if bytes.get(after_ident) == Some(&b':') {
                let val_start = skip_ron_ws_and_comments(bytes, after_ident + 1);
                let mut cur = val_start;
                let mut val_depth: usize = 0;
                while cur < bytes.len() {
                    let skipped = skip_ron_ws_and_comments(bytes, cur);
                    if skipped != cur {
                        cur = skipped;
                        continue;
                    }
                    let c = bytes[cur];
                    if c == b'"' {
                        cur = skip_ron_string(bytes, cur);
                        continue;
                    }
                    if matches!(c, b'(' | b'[' | b'{') {
                        val_depth += 1;
                        cur += 1;
                        continue;
                    }
                    if matches!(c, b')' | b']' | b'}') {
                        if val_depth == 0 {
                            break;
                        }
                        val_depth -= 1;
                        cur += 1;
                        continue;
                    }
                    if c == b',' && val_depth == 0 {
                        break;
                    }
                    cur += 1;
                }
                let val_end = trim_ron_value_end(src, val_start, cur);
                return Some((val_start, val_end));
            }
        }

        i += 1;
    }

    None
}

fn unwrap_ron_paren_group(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let open = bytes.iter().position(|&b| b == b'(')?;
    // Ensure only identifier / path characters precede `(` (e.g. `Srgba(...)`, `Path(...)`, or `(...)`).
    if !bytes[..open]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b' ' | b'\t'))
    {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        let skipped = skip_ron_ws_and_comments(bytes, i);
        if skipped != i {
            i = skipped;
            continue;
        }
        match bytes[i] {
            b'"' => i = skip_ron_string(bytes, i),
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&trimmed[open + 1..i]);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn parse_ron_string_literal(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('"') || !trimmed.ends_with('"') || trimmed.len() < 2 {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next()? {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

fn escape_ron_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn rgb_floats_to_hex(r: f64, g: f64, b: f64) -> Option<String> {
    if !r.is_finite() || !g.is_finite() || !b.is_finite() {
        return None;
    }
    let to_u8 = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(format!("#{:02x}{:02x}{:02x}", to_u8(r), to_u8(g), to_u8(b)))
}

fn hex_to_rgb_floats(hex: &str) -> Option<(f64, f64, f64)> {
    let clean = hex.trim().strip_prefix('#')?;
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some((
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    ))
}

fn parse_named_rgb_fields(ron_block: &str) -> Option<String> {
    let (rs, re) = find_ron_field_value_span(ron_block, "red")?;
    let (gs, ge) = find_ron_field_value_span(ron_block, "green")?;
    let (bs, be) = find_ron_field_value_span(ron_block, "blue")?;
    let r: f64 = ron_block[rs..re].trim().parse().ok()?;
    let g: f64 = ron_block[gs..ge].trim().parse().ok()?;
    let b: f64 = ron_block[bs..be].trim().parse().ok()?;
    rgb_floats_to_hex(r, g, b)
}

fn parse_first_float_triplet(raw: &str) -> Option<String> {
    // Handles `(r, g, b)`, `[r, g, b]`, `Single((r, g, b))`, `Single([r, g, b])`,
    // `Gradient(colors: [(r, g, b), ...])`, etc.
    let bytes = raw.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        let close = match b {
            b'(' => b')',
            b'[' => b']',
            _ => continue,
        };
        if let Some(rel_end) = bytes[idx + 1..].iter().position(|&c| c == close) {
            let candidate = &raw[idx + 1..idx + 1 + rel_end];
            if candidate.contains(['(', '[', '{']) {
                continue;
            }
            let nums: Vec<f64> = candidate
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f64>().ok())
                .collect();
            if nums.len() >= 3 {
                return rgb_floats_to_hex(nums[0], nums[1], nums[2]);
            }
        }
    }
    None
}

/// Extracts the top-level `base: ( red: <f>, green: <f>, blue: <f>, ... )` RGB color
/// from a COSMIC theme RON file (`CosmicTheme.{Dark|Light}/v1/{background|accent}`) and
/// converts normalized `0.0..=1.0` floats into `#rrggbb`.
pub fn parse_cosmic_ron_base_rgb(raw: &str) -> Option<String> {
    let (start, end) = find_ron_field_value_span(raw, "base")?;
    let base_val = raw[start..end].trim();
    let inner = unwrap_ron_paren_group(base_val)?;
    parse_named_rgb_fields(inner).or_else(|| parse_first_float_triplet(base_val))
}

/// Maps a COSMIC `scaling_mode` variant (`Zoom` / `Fit` / `Stretch`) into S² wallpaper fit mode.
pub fn map_cosmic_fit_to_s2(raw: &str) -> Option<String> {
    match raw.trim() {
        "Zoom" => Some("cover".to_owned()),
        "Fit" => Some("contain".to_owned()),
        "Stretch" => Some("fill".to_owned()),
        _ => None,
    }
}

/// Maps an S² wallpaper fit mode into a COSMIC `scaling_mode` RON variant.
pub fn map_s2_fit_to_cosmic(fit: &str) -> &'static str {
    match fit.trim().to_ascii_lowercase().as_str() {
        "cover" => "Zoom",
        "contain" => "Fit",
        "fill" => "Stretch",
        _ => "Zoom",
    }
}

/// Parses `com.system76.CosmicBackground/v1/all` RON into
/// `(image_path, fit_mode, solid_color_hex)`.
pub fn parse_cosmic_background_ron(raw: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut image_path = None;
    let mut solid_color = None;

    if let Some((start, end)) = find_ron_field_value_span(raw, "source") {
        let source_val = raw[start..end].trim();
        if let Some(rest) = source_val.strip_prefix("Path")
            && rest.trim_start().starts_with('(')
            && let Some(inner) = unwrap_ron_paren_group(source_val)
            && let Some(path) = parse_ron_string_literal(inner)
            && !path.is_empty()
        {
            image_path = Some(path);
        } else if let Some(rest) = source_val.strip_prefix("Color")
            && rest.trim_start().starts_with('(')
            && let Some(inner) = unwrap_ron_paren_group(source_val)
        {
            solid_color =
                parse_named_rgb_fields(inner).or_else(|| parse_first_float_triplet(inner));
        }
    }

    let fit_mode = find_ron_field_value_span(raw, "scaling_mode")
        .and_then(|(s, e)| map_cosmic_fit_to_s2(&raw[s..e]));

    (image_path, fit_mode, solid_color)
}

fn insert_field_before_closing_paren(ron: &str, field_line: &str) -> String {
    if let Some(close_idx) = ron.rfind(')') {
        let before = ron[..close_idx].trim_end();
        let needs_comma = !before.ends_with(',') && !before.ends_with('(');
        let mut out = String::with_capacity(ron.len() + field_line.len() + 8);
        out.push_str(before);
        if needs_comma {
            out.push(',');
        }
        out.push('\n');
        out.push_str("    ");
        out.push_str(field_line);
        out.push_str(",\n");
        out.push_str(&ron[close_idx..]);
        out
    } else {
        ron.to_owned()
    }
}

/// Updates `source` and `scaling_mode` inside a `com.system76.CosmicBackground/v1/all` RON
/// document without disturbing unrelated fields, or synthesizes a clean default RON document.
pub fn update_cosmic_background_ron(existing: Option<&str>, img_path: &str, fit: &str) -> String {
    let escaped = escape_ron_string(img_path);
    let cosmic_fit = map_s2_fit_to_cosmic(fit);
    let source_expr = format!("Path(\"{escaped}\")");

    if let Some(raw) = existing {
        let trimmed = raw.trim();
        if trimmed.starts_with('(') && trimmed.ends_with(')') {
            let mut updated = raw.to_owned();
            if let Some((s, e)) = find_ron_field_value_span(&updated, "source") {
                updated.replace_range(s..e, &source_expr);
            } else {
                updated =
                    insert_field_before_closing_paren(&updated, &format!("source: {source_expr}"));
            }

            if let Some((s, e)) = find_ron_field_value_span(&updated, "scaling_mode") {
                updated.replace_range(s..e, cosmic_fit);
            } else {
                updated = insert_field_before_closing_paren(
                    &updated,
                    &format!("scaling_mode: {cosmic_fit}"),
                );
            }
            return updated;
        }
    }

    format!(
        "(\n    output: \"all\",\n    source: {source_expr},\n    filter_by_theme: true,\n    rotation_frequency: 300,\n    filter_method: Lanczos,\n    scaling_mode: {cosmic_fit},\n    sampling_method: Alphanumeric,\n)\n"
    )
}

/// Non-destructively updates the top-level `base` RGB floats inside an existing COSMIC theme
/// RON file (`CosmicTheme.{Dark|Light}/v1/{background|accent}`), preserving `alpha` and every
/// other field verbatim.
pub fn update_cosmic_ron_base_rgb(existing: &str, hex: &str) -> Option<String> {
    let (r, g, b) = hex_to_rgb_floats(hex)?;
    let (bs, be) = find_ron_field_value_span(existing, "base")?;
    let mut base_block = existing[bs..be].to_owned();

    // Verify all three channels exist before mutating so we never partially corrupt a file.
    find_ron_field_value_span(&base_block, "red")?;
    find_ron_field_value_span(&base_block, "green")?;
    find_ron_field_value_span(&base_block, "blue")?;

    for (channel, value) in [("red", r), ("green", g), ("blue", b)] {
        let (cs, ce) = find_ron_field_value_span(&base_block, channel)?;
        base_block.replace_range(cs..ce, &format!("{value:.7}"));
    }

    let mut out = existing.to_owned();
    out.replace_range(bs..be, &base_block);
    Some(out)
}

fn write_file_atomic(path: &Path, contents: &str) -> Result<(), S2Error> {
    let parent = path.parent().ok_or_else(|| {
        S2Error::Adapter(format!("invalid COSMIC config path `{}`", path.display()))
    })?;
    fs::create_dir_all(parent).map_err(|e| {
        S2Error::Adapter(format!(
            "failed to create COSMIC config directory `{}`: {e}",
            parent.display()
        ))
    })?;

    static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp_path = parent.join(format!(".{file_name}.s2-tmp-{pid}-{seq}"));

    fs::write(&tmp_path, contents).map_err(|e| {
        S2Error::Adapter(format!(
            "failed to write temporary COSMIC config `{}`: {e}",
            tmp_path.display()
        ))
    })?;
    if let Err(rename_err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        fs::write(path, contents).map_err(|write_err| {
            S2Error::Adapter(format!(
                "failed to persist COSMIC config `{}` (rename: {rename_err}; fallback write: {write_err})",
                path.display()
            ))
        })?;
    }
    Ok(())
}

fn active_cosmic_theme_app(home: Option<&Path>) -> &'static str {
    let is_dark = read_cosmic_config_file(home, COSMIC_THEME_MODE_APP, "is_dark")
        .and_then(|raw| parse_cosmic_is_dark(&raw))
        .unwrap_or(true);
    if is_dark {
        COSMIC_THEME_DARK_APP
    } else {
        COSMIC_THEME_LIGHT_APP
    }
}

// ============================================================================
// `LinuxDesktopAdapter` IMPLEMENTATION
// ============================================================================

impl LinuxDesktopAdapter for CosmicDesktopAdapter {
    fn id(&self) -> &'static str {
        "cosmic"
    }

    fn appearance_backend(&self) -> AppearanceBackend {
        AppearanceBackend::CosmicConfig
    }

    fn list_monitors(&self, probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
        if !probe.wayland || !command_in_path("cosmic-randr") {
            return Vec::new();
        }
        if let Ok(out) = run_display_cmd(
            "cosmic-randr",
            &["list"],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        ) && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            return parse_cosmic_randr_list(&text);
        }
        Vec::new()
    }

    fn capture_rgb(
        &self,
        host: &str,
        probe: &LinuxNamespaceProbe,
        monitors: &[DisplayMonitorRecord],
        target: Option<&DisplayMonitorRecord>,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, S2Error> {
        if !probe.wayland {
            return Ok(None);
        }

        let mut primary_err: Option<S2Error> = None;
        if command_in_path("cosmic-screenshot") {
            match capture_cosmic_screenshot(host, monitors, target) {
                Ok(img) => return Ok(Some(img)),
                Err(err) => primary_err = Some(err),
            }
        }

        // Fallback to pure-Rust D-Bus `xdg-desktop-portal` when COSMIC is the active desktop
        // or when `cosmic-screenshot` was invoked and failed.
        let try_portal =
            probe.appearance == AppearanceBackend::CosmicConfig || primary_err.is_some();
        let has_portal =
            dbus_portal::resolve_dbus_session_socket_path().is_some() || command_in_path("gdbus");
        if try_portal && has_portal {
            match dbus_portal::capture_via_xdg_portal(host, monitors, target) {
                Ok(img) => return Ok(Some(img)),
                Err(portal_err) => {
                    return match primary_err {
                        Some(prev) => {
                            Err(S2Error::Adapter(format!("{prev}; fallback {portal_err}")))
                        }
                        None => Err(portal_err),
                    };
                }
            }
        }

        match primary_err {
            Some(err) => Err(err),
            None => Ok(None),
        }
    }

    fn read_theme(&self, fallback: &str) -> String {
        let home = current_home_dir();
        if let Some(raw) =
            read_cosmic_config_file(home.as_deref(), COSMIC_THEME_MODE_APP, "is_dark")
            && let Some(is_dark) = parse_cosmic_is_dark(&raw)
        {
            return if is_dark {
                "dark".to_owned()
            } else {
                "light".to_owned()
            };
        }
        fallback.to_owned()
    }

    fn read_wallpaper(&self, fallback_path: &str, fallback_fit: &str) -> (String, String) {
        let home = current_home_dir();
        if let Some(raw) = read_cosmic_config_file(home.as_deref(), COSMIC_BACKGROUND_APP, "all") {
            let (img_opt, fit_opt, _) = parse_cosmic_background_ron(&raw);
            return (
                img_opt.unwrap_or_else(|| fallback_path.to_owned()),
                fit_opt.unwrap_or_else(|| fallback_fit.to_owned()),
            );
        }
        (fallback_path.to_owned(), fallback_fit.to_owned())
    }

    fn read_color(&self, is_bg: bool, fallback: &str) -> String {
        let home = current_home_dir();
        if is_bg {
            if let Some(bg_ron) =
                read_cosmic_config_file(home.as_deref(), COSMIC_BACKGROUND_APP, "all")
            {
                let (_, _, solid_color) = parse_cosmic_background_ron(&bg_ron);
                if let Some(hex) = solid_color {
                    return hex;
                }
            }
            let theme_app = active_cosmic_theme_app(home.as_deref());
            if let Some(raw) = read_cosmic_config_file(home.as_deref(), theme_app, "background")
                && let Some(hex) = parse_cosmic_ron_base_rgb(&raw)
            {
                return hex;
            }
        } else {
            let theme_app = active_cosmic_theme_app(home.as_deref());
            if let Some(raw) = read_cosmic_config_file(home.as_deref(), theme_app, "accent")
                && let Some(hex) = parse_cosmic_ron_base_rgb(&raw)
            {
                return hex;
            }
        }
        fallback.to_owned()
    }

    fn set_theme(&self, theme: &str, dry_run: bool) -> Result<String, S2Error> {
        let is_dark = if theme == "dark" { "true" } else { "false" };
        let home = current_home_dir();
        let display_path = cosmic_display_path(home.as_deref(), COSMIC_THEME_MODE_APP, "is_dark");
        let native_action = format!("write `{is_dark}` to {display_path}");
        if !dry_run {
            let home_dir = home.ok_or_else(|| {
                S2Error::Adapter(
                    "HOME environment variable is not set; cannot write COSMIC theme config".into(),
                )
            })?;
            let target = cosmic_user_config_path(&home_dir, COSMIC_THEME_MODE_APP, "is_dark");
            write_file_atomic(&target, is_dark)?;
        }
        Ok(native_action)
    }

    fn set_wallpaper(&self, img_path: &str, fit: &str, dry_run: bool) -> Result<String, S2Error> {
        let home = current_home_dir();
        let cosmic_fit = map_s2_fit_to_cosmic(fit);
        let display_path = cosmic_display_path(home.as_deref(), COSMIC_BACKGROUND_APP, "all");
        let escaped = escape_ron_string(img_path);
        let native_action = format!(
            "write CosmicBackground RON (source: Path(\"{escaped}\"), scaling_mode: {cosmic_fit}) to {display_path}"
        );
        if !dry_run {
            let home_dir = home.ok_or_else(|| {
                S2Error::Adapter(
                    "HOME environment variable is not set; cannot write COSMIC background config"
                        .into(),
                )
            })?;
            let existing = read_cosmic_config_file(Some(&home_dir), COSMIC_BACKGROUND_APP, "all");
            let updated = update_cosmic_background_ron(existing.as_deref(), img_path, fit);
            let target = cosmic_user_config_path(&home_dir, COSMIC_BACKGROUND_APP, "all");
            write_file_atomic(&target, &updated)?;
        }
        Ok(native_action)
    }

    fn set_color(&self, is_bg: bool, hex: &str, dry_run: bool) -> Result<String, S2Error> {
        let home = current_home_dir();
        let theme_app = active_cosmic_theme_app(home.as_deref());
        let key = if is_bg { "background" } else { "accent" };
        let display_path = cosmic_display_path(home.as_deref(), theme_app, key);
        let native_action = format!("update `base` RGB ({hex}) in {display_path}");
        if !dry_run {
            let home_dir = home.ok_or_else(|| {
                S2Error::Adapter(
                    "HOME environment variable is not set; cannot write COSMIC theme color".into(),
                )
            })?;
            let existing =
                read_cosmic_config_file(Some(&home_dir), theme_app, key).ok_or_else(|| {
                    S2Error::Adapter(format!(
                        "no existing COSMIC theme template found for `{theme_app}/v1/{key}`; refusing to overwrite unknown schema"
                    ))
                })?;
            let updated = update_cosmic_ron_base_rgb(&existing, hex).ok_or_else(|| {
                S2Error::Adapter(format!(
                    "could not locate `base` RGB fields in `{theme_app}/v1/{key}`"
                ))
            })?;
            let target = cosmic_user_config_path(&home_dir, theme_app, key);
            write_file_atomic(&target, &updated)?;
        }
        Ok(native_action)
    }
}

// ============================================================================
// UNIT TESTS (PURE RUST — RUNS ON BOTH WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{
        display_backend_for_probe, is_wayland_socket_name, ranked_wayland_socket_names,
        resolve_desktop,
    };
    use crate::probe::{ProbeSignals, infer_desktop_from_process_names};
    use crate::{InitSystem, LinuxAdapter};
    use s2_engine::DesktopAdapter;
    use s2_spec::NamespacePath;

    #[test]
    fn parse_cosmic_randr_list_parses_real_pop_os_single_multi_and_disabled_outputs() {
        // Real Pop!_OS 24.04 COSMIC `cosmic-randr list` output:
        let single_raw = "\
HDMI-A-2 (enabled)
  Make: Gateway 2000
  Model: KX2153
  Physical Size: 480 x 270 mm
  Position: 0,0
  Scale: 100%
  Transform: normal
  Adaptive Sync Support: false
  Adaptive Sync: false
  Xwayland primary: true

  Modes:
    1920x1080 @  60.000 Hz (current) (preferred)
    1680x1050 @  59.883 Hz
";
        let single = parse_cosmic_randr_list(single_raw);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].id, "mon-1");
        assert_eq!(single[0].native_id, "HDMI-A-2");
        assert_eq!(single[0].name, "Gateway 2000 KX2153");
        assert_eq!(single[0].width, 1920);
        assert_eq!(single[0].height, 1080);
        assert_eq!(single[0].x, 0);
        assert_eq!(single[0].y, 0);
        assert_eq!(single[0].refresh_hz, 60);
        assert_eq!(single[0].scale, 1.0);
        assert!(single[0].primary);

        // Multi-monitor with fractional scaling, negative offsets, fallback connector name,
        // and a disabled output that must be skipped.
        let multi_raw = "\
eDP-1 (enabled)
  Make:
  Model:
  Position: -1920, 120
  Scale: 125%
  Xwayland primary: false

  Modes:
    2880x1800 @ 119.998 Hz (current) (preferred)
    1920x1200 @  60.000 Hz

DP-1 (disabled)
  Make: Samsung
  Model: SyncMaster
  Position: 3840,0
  Scale: 100%
  Xwayland primary: false

  Modes:
    1920x1080 @  60.000 Hz (current)

HDMI-A-2 (enabled)
  Make: Dell Inc.
  Model: DELL U2723QE
  Position: 0,0
  Scale: 150%
  Xwayland primary: true

  Modes:
    3840x2160 @  59.997 Hz (current) (preferred)
";
        let multi = parse_cosmic_randr_list(multi_raw);
        assert_eq!(multi.len(), 2, "disabled outputs must be skipped");

        // Primary (`HDMI-A-2`) sorted first as `mon-1`.
        assert_eq!(multi[0].id, "mon-1");
        assert_eq!(multi[0].native_id, "HDMI-A-2");
        assert_eq!(multi[0].name, "Dell Inc. DELL U2723QE");
        assert_eq!(multi[0].width, 3840);
        assert_eq!(multi[0].height, 2160);
        assert_eq!(multi[0].x, 0);
        assert_eq!(multi[0].y, 0);
        assert_eq!(multi[0].refresh_hz, 60);
        assert_eq!(multi[0].scale, 1.5);
        assert!(multi[0].primary);

        // Secondary (`eDP-1`) falls back to connector name when Make/Model are blank.
        assert_eq!(multi[1].id, "mon-2");
        assert_eq!(multi[1].native_id, "eDP-1");
        assert_eq!(multi[1].name, "eDP-1");
        assert_eq!(multi[1].width, 2880);
        assert_eq!(multi[1].height, 1800);
        assert_eq!(multi[1].x, -1920);
        assert_eq!(multi[1].y, 120);
        assert_eq!(multi[1].refresh_hz, 120);
        assert_eq!(multi[1].scale, 1.25);
        assert!(!multi[1].primary);

        // When no output has `Xwayland primary: true`, first enabled output is promoted to primary.
        let no_primary = "\
DP-2 (enabled)
  Model: LG UltraFine
  Position: 0,0
  Scale: 200%
  Xwayland primary: false

  Modes:
    3840x2160 @ 60.000 Hz (current)
";
        let promoted = parse_cosmic_randr_list(no_primary);
        assert_eq!(promoted.len(), 1);
        assert_eq!(promoted[0].name, "LG UltraFine");
        assert_eq!(promoted[0].scale, 2.0);
        assert!(promoted[0].primary);

        // ANSI-colored output is stripped cleanly too.
        let ansi_raw = "\x1b[1;32mHDMI-A-2\x1b[0m (enabled)\n  Position: 0,0\n  Scale: 100%\n  Modes:\n    \x1b[1m1920x1080 @ 60.000 Hz (current)\x1b[0m\n";
        let ansi_mons = parse_cosmic_randr_list(ansi_raw);
        assert_eq!(ansi_mons.len(), 1);
        assert_eq!(ansi_mons[0].native_id, "HDMI-A-2");
        assert_eq!(ansi_mons[0].width, 1920);
    }

    #[test]
    fn cosmic_ron_theme_and_background_parsers_cover_dark_light_accent_and_wallpapers() {
        assert_eq!(parse_cosmic_is_dark("true\n"), Some(true));
        assert_eq!(parse_cosmic_is_dark("  false  "), Some(false));
        assert_eq!(parse_cosmic_is_dark(""), None);
        assert_eq!(parse_cosmic_is_dark("maybe"), None);

        // Dark background (#1b1b1b) with nested component.base that must NOT override top-level base.
        let dark_bg_ron = r#"(
    base: (
        red: 0.10588235,
        green: 0.10588235,
        blue: 0.10588235,
        alpha: 1.0,
    ),
    component: (
        base: (
            red: 0.9,
            green: 0.9,
            blue: 0.9,
            alpha: 1.0,
        ),
    ),
)"#;
        assert_eq!(
            parse_cosmic_ron_base_rgb(dark_bg_ron),
            Some("#1b1b1b".to_owned())
        );

        // Light background (#d7d7d7).
        let light_bg_ron = r#"(
    base: (
        red: 0.84313726,
        green: 0.84313726,
        blue: 0.84313726,
        alpha: 1.0,
    ),
)"#;
        assert_eq!(
            parse_cosmic_ron_base_rgb(light_bg_ron),
            Some("#d7d7d7".to_owned())
        );

        // COSMIC default cyan accent (#63d0df).
        let accent_ron = r#"(
    base: (
        red: 0.3882353,
        green: 0.8156863,
        blue: 0.8745098,
        alpha: 1.0,
    ),
    hover: (
        red: 0.45,
        green: 0.85,
        blue: 0.9,
        alpha: 1.0,
    ),
)"#;
        assert_eq!(
            parse_cosmic_ron_base_rgb(accent_ron),
            Some("#63d0df".to_owned())
        );

        // Non-destructive base RGB update round-trips and preserves sibling `hover` block verbatim.
        let updated_accent = update_cosmic_ron_base_rgb(accent_ron, "#1e1e2e").unwrap();
        assert_eq!(
            parse_cosmic_ron_base_rgb(&updated_accent),
            Some("#1e1e2e".to_owned())
        );
        assert!(updated_accent.contains("hover:"));
        assert!(updated_accent.contains("red: 0.45"));

        // CosmicBackground/v1/all with Path(...) and Zoom / Fit / Stretch scaling modes.
        let bg_zoom = r#"(
    output: "all",
    source: Path("/usr/share/backgrounds/cosmic/orion_nebula_nasa_heic0601a.jpg"),
    filter_by_theme: true,
    rotation_frequency: 300,
    filter_method: Lanczos,
    scaling_mode: Zoom,
    sampling_method: Alphanumeric,
)"#;
        assert_eq!(
            parse_cosmic_background_ron(bg_zoom),
            (
                Some("/usr/share/backgrounds/cosmic/orion_nebula_nasa_heic0601a.jpg".to_owned()),
                Some("cover".to_owned()),
                None,
            )
        );

        let bg_fit = "(output: \"all\", source: Path(\"/home/user/My \\\"Pic\\\" (1).png\"), scaling_mode: Fit)";
        assert_eq!(
            parse_cosmic_background_ron(bg_fit),
            (
                Some("/home/user/My \"Pic\" (1).png".to_owned()),
                Some("contain".to_owned()),
                None,
            )
        );

        let bg_stretch = "(output: \"all\", source: Path(\"/tmp/bg.png\"), scaling_mode: Stretch)";
        assert_eq!(
            parse_cosmic_background_ron(bg_stretch),
            (
                Some("/tmp/bg.png".to_owned()),
                Some("fill".to_owned()),
                None
            )
        );

        // Solid color background: Color(Single((r, g, b))) and Color(Single([r, g, b])).
        let bg_color_tuple = "(output: \"all\", source: Color(Single((0.3882353, 0.8156863, 0.8745098))), scaling_mode: Zoom)";
        assert_eq!(
            parse_cosmic_background_ron(bg_color_tuple),
            (None, Some("cover".to_owned()), Some("#63d0df".to_owned()))
        );

        let bg_color_array = "(output: \"all\", source: Color(Single([0.10588235, 0.10588235, 0.10588235])), scaling_mode: Fit)";
        assert_eq!(
            parse_cosmic_background_ron(bg_color_array),
            (None, Some("contain".to_owned()), Some("#1b1b1b".to_owned()))
        );

        // Updating CosmicBackground RON preserves existing fields and replaces Color(...) cleanly.
        let replaced =
            update_cosmic_background_ron(Some(bg_zoom), "/home/user/wall.png", "contain");
        assert_eq!(
            parse_cosmic_background_ron(&replaced),
            (
                Some("/home/user/wall.png".to_owned()),
                Some("contain".to_owned()),
                None,
            )
        );
        assert!(replaced.contains("rotation_frequency: 300"));
        assert!(replaced.contains("filter_method: Lanczos"));

        let replaced_from_color =
            update_cosmic_background_ron(Some(bg_color_tuple), "/home/user/new.jpg", "fill");
        assert_eq!(
            parse_cosmic_background_ron(&replaced_from_color),
            (
                Some("/home/user/new.jpg".to_owned()),
                Some("fill".to_owned()),
                None,
            )
        );
    }

    #[test]
    fn wayland_socket_discovery_skips_cosmic_renderd_auxiliary_socket() {
        assert!(is_wayland_socket_name("wayland-0"));
        assert!(is_wayland_socket_name("wayland-1"));
        assert!(is_wayland_socket_name("wayland-12"));
        assert!(!is_wayland_socket_name("wayland-1-renderD128"));
        assert!(!is_wayland_socket_name("wayland-0-renderD129"));
        assert!(!is_wayland_socket_name("wayland-1.lock"));
        assert!(!is_wayland_socket_name("wayland-1-renderD128.lock"));
        assert!(!is_wayland_socket_name("wayland-"));
        assert!(!is_wayland_socket_name("bus"));

        let sockets = ranked_wayland_socket_names([
            "bus",
            "wayland-1-renderD128",
            "wayland-1-renderD128.lock",
            "wayland-1.lock",
            "wayland-2",
            "wayland-1",
        ]);
        assert_eq!(sockets, vec!["wayland-1", "wayland-2"]);
    }

    #[test]
    fn passive_cosmic_detection_takes_priority_over_gsettings() {
        assert_eq!(
            infer_desktop_from_process_names(["systemd", "cosmic-comp", "cosmic-panel"]),
            Some("COSMIC")
        );
        assert_eq!(
            infer_desktop_from_process_names(["systemd", "cosmic-session"]),
            Some("COSMIC")
        );

        // Even with `has_gsettings: true` (standard on Pop!_OS for GTK apps) and no
        // `XDG_CURRENT_DESKTOP` over bare SSH, passive `cosmic-comp` inference selects COSMIC.
        let probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-1".into()),
            xdg_current_desktop: infer_desktop_from_process_names(["systemd", "cosmic-comp"])
                .map(str::to_owned),
            has_gsettings: true,
            ..ProbeSignals::default()
        });
        assert_eq!(probe.appearance, AppearanceBackend::CosmicConfig);
        assert_eq!(probe.appearance.label(), "linux/cosmic-config");
        assert_eq!(
            display_backend_for_probe(&probe),
            Some("linux/cosmic-wayland")
        );

        let desktop = resolve_desktop(&probe);
        assert_eq!(desktop.id(), "cosmic");
        assert_eq!(
            desktop.appearance_backend(),
            AppearanceBackend::CosmicConfig
        );
    }

    #[test]
    fn cosmic_screenshot_helpers_and_appearance_dry_run_plans() {
        assert_eq!(
            build_cosmic_screenshot_args("/tmp/s2-cosmic-42"),
            vec![
                "--interactive=false",
                "--modal=false",
                "--notify=false",
                "--save-dir",
                "/tmp/s2-cosmic-42",
            ]
        );
        assert_eq!(
            parse_cosmic_screenshot_stdout_path(
                "/tmp/s2-cosmic-1234-1/Screenshot_2026-12-21_19-18-24.png\n"
            ),
            Some(PathBuf::from(
                "/tmp/s2-cosmic-1234-1/Screenshot_2026-12-21_19-18-24.png"
            ))
        );
        assert_eq!(
            parse_cosmic_screenshot_stdout_path("file:///tmp/s2-cosmic-1234-1/Screenshot.png\n"),
            Some(PathBuf::from("/tmp/s2-cosmic-1234-1/Screenshot.png"))
        );
        assert_eq!(parse_cosmic_screenshot_stdout_path("   \n"), None);

        // Dry-run receipts through full LinuxAdapter with pinned COSMIC probe.
        let cosmic_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-1".into()),
            xdg_current_desktop: Some("COSMIC".into()),
            has_gsettings: true,
            ..ProbeSignals::default()
        });
        let adapter = LinuxAdapter::with_namespace_probe(InitSystem::Systemd, cosmic_probe);

        let theme_dark = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.theme").unwrap(),
                &["dark".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(theme_dark.outcome, "planned_dry_run");
        assert_eq!(theme_dark.backend, "linux/cosmic-config");
        let dark_action = theme_dark.native_action.as_deref().unwrap();
        assert!(dark_action.contains("`true`"), "got: {dark_action}");
        assert!(
            dark_action.contains("com.system76.CosmicTheme.Mode")
                && dark_action.contains("is_dark"),
            "got: {dark_action}"
        );

        let theme_light = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.theme").unwrap(),
                &["light".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(theme_light.outcome, "planned_dry_run");
        assert!(
            theme_light
                .native_action
                .as_deref()
                .unwrap()
                .contains("`false`")
        );

        let wp_plan = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.background.image").unwrap(),
                &["/home/user/orion.jpg".into(), "contain".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(wp_plan.outcome, "planned_dry_run");
        assert_eq!(wp_plan.backend, "linux/cosmic-config");
        let wp_action = wp_plan.native_action.as_deref().unwrap();
        assert!(
            wp_action.contains("Path(\"/home/user/orion.jpg\")"),
            "got: {wp_action}"
        );
        assert!(wp_action.contains("scaling_mode: Fit"), "got: {wp_action}");
        assert!(
            wp_action.contains("com.system76.CosmicBackground") && wp_action.contains("all"),
            "got: {wp_action}"
        );

        let bg_color_plan = adapter
            .namespace_set(
                &NamespacePath::parse("appearance.background.color").unwrap(),
                &["#1b1b1b".into()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(bg_color_plan.outcome, "planned_dry_run");
        assert!(
            bg_color_plan
                .native_action
                .as_deref()
                .unwrap()
                .contains("#1b1b1b")
        );
    }

    #[test]
    fn cosmic_layered_config_reader_and_atomic_writer_round_trip() {
        let tmp = TempCaptureDir::create().unwrap();
        let fake_home = &tmp.path;

        // Write `is_dark` atomically and read back via `read_cosmic_config_file`.
        let mode_path = cosmic_user_config_path(fake_home, COSMIC_THEME_MODE_APP, "is_dark");
        write_file_atomic(&mode_path, "false").unwrap();
        let raw_mode =
            read_cosmic_config_file(Some(fake_home), COSMIC_THEME_MODE_APP, "is_dark").unwrap();
        assert_eq!(parse_cosmic_is_dark(&raw_mode), Some(false));

        // Write `CosmicBackground/v1/all` and update it non-destructively.
        let bg_path = cosmic_user_config_path(fake_home, COSMIC_BACKGROUND_APP, "all");
        let initial_bg =
            update_cosmic_background_ron(None, "/usr/share/backgrounds/a.jpg", "cover");
        write_file_atomic(&bg_path, &initial_bg).unwrap();
        let loaded_bg =
            read_cosmic_config_file(Some(fake_home), COSMIC_BACKGROUND_APP, "all").unwrap();
        assert_eq!(
            parse_cosmic_background_ron(&loaded_bg),
            (
                Some("/usr/share/backgrounds/a.jpg".to_owned()),
                Some("cover".to_owned()),
                None,
            )
        );
    }
}
