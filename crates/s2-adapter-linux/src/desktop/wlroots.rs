//! Generic wlroots / Sway Wayland compositor sub-adapter:
//! - Monitor enumeration via `wlr-randr`
//! - Screenshot capture via `grim` (shared with `hyprland`)
//! - Generic Wayland appearance (best-effort `gsettings` theme + OSC 10/11 colors)

use super::gnome::{read_gsettings_color_scheme_fallback, set_gsettings_color_scheme_best_effort};
use super::hyprland::capture_wayland_grim;
use super::{
    LinuxDesktopAdapter, MAX_MONITOR_TEXT_BYTES, MONITOR_QUERY_TIMEOUT, emit_tty_osc_color,
    finalize_monitors, run_display_cmd, sanitize_refresh_hz, sanitize_scale,
};
use crate::probe::{AppearanceBackend, LinuxNamespaceProbe};
use crate::command::command_in_path;
use s2_engine::S2Error;
use s2_spec::DisplayMonitorRecord;

/// Generic wlroots / Sway Wayland desktop sub-adapter (`wlr-randr` + `grim`).
pub struct WlrootsDesktop;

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

impl LinuxDesktopAdapter for WlrootsDesktop {
    fn id(&self) -> &'static str {
        "wlroots"
    }

    fn appearance_backend(&self) -> AppearanceBackend {
        AppearanceBackend::GenericDesktop
    }

    fn list_monitors(&self, probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
        if !probe.wayland || !command_in_path("wlr-randr") {
            return Vec::new();
        }
        if let Ok(out) = run_display_cmd(
            "wlr-randr",
            &[],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        ) && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            return parse_wlr_randr_output(&text);
        }
        Vec::new()
    }

    fn capture_rgb(
        &self,
        _host: &str,
        probe: &LinuxNamespaceProbe,
        _monitors: &[DisplayMonitorRecord],
        target: Option<&DisplayMonitorRecord>,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, S2Error> {
        if !probe.wayland || !command_in_path("grim") {
            return Ok(None);
        }
        capture_wayland_grim(target)
            .map(Some)
            .map_err(S2Error::Adapter)
    }

    fn read_theme(&self, fallback: &str) -> String {
        read_gsettings_color_scheme_fallback(fallback)
    }

    fn read_wallpaper(&self, fallback_path: &str, fallback_fit: &str) -> (String, String) {
        (fallback_path.to_owned(), fallback_fit.to_owned())
    }

    fn read_color(&self, _is_bg: bool, fallback: &str) -> String {
        fallback.to_owned()
    }

    fn set_theme(&self, theme: &str, dry_run: bool) -> Result<String, S2Error> {
        set_gsettings_color_scheme_best_effort(theme, dry_run)
    }

    fn set_wallpaper(&self, img_path: &str, _fit: &str, dry_run: bool) -> Result<String, S2Error> {
        let uri = if img_path.starts_with("file://") {
            img_path.to_owned()
        } else {
            format!("file://{img_path}")
        };
        let native_action = format!("gsettings set org.gnome.desktop.background picture-uri {uri}");
        if !dry_run {
            return Err(S2Error::Adapter(
                "no supported wallpaper backend (`gsettings`, `plasma-apply-wallpaperimage`, `swww`, `hyprctl`) found"
                    .into(),
            ));
        }
        Ok(native_action)
    }

    fn set_color(&self, is_bg: bool, hex: &str, dry_run: bool) -> Result<String, S2Error> {
        let role = if is_bg { "background" } else { "foreground" };
        let osc_code: u8 = if is_bg { 11 } else { 10 };
        let native_action = format!("OSC {osc_code} ; {hex} ({role} color)");
        if !dry_run {
            emit_tty_osc_color(osc_code, hex);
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
    fn wlroots_generic_wayland_appearance_dry_run_actions() {
        let wlr = WlrootsDesktop;
        assert_eq!(wlr.id(), "wlroots");
        assert_eq!(wlr.appearance_backend(), AppearanceBackend::GenericDesktop);
        assert_eq!(
            wlr.set_theme("light", true).unwrap(),
            "gsettings set org.gnome.desktop.interface color-scheme prefer-light"
        );
        assert_eq!(
            wlr.set_wallpaper("/tmp/bg.png", "cover", true).unwrap(),
            "gsettings set org.gnome.desktop.background picture-uri file:///tmp/bg.png"
        );
        assert_eq!(
            wlr.set_color(false, "#ffffff", true).unwrap(),
            "OSC 10 ; #ffffff (foreground color)"
        );
    }
}
