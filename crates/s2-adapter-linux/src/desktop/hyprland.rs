//! Hyprland Wayland compositor sub-adapter:
//! - Monitor enumeration via `hyprctl monitors -j`
//! - Screenshot capture via `grim` (PPM P6 stdout)
//! - Wallpaper read/write via `swww` / `hyprctl hyprpaper` + best-effort `gsettings` theme

use super::gnome::{read_gsettings_color_scheme_fallback, set_gsettings_color_scheme_best_effort};
use super::{
    CAPTURE_TIMEOUT, LinuxDesktopAdapter, MAX_CAPTURE_BYTES, MAX_MONITOR_TEXT_BYTES,
    MONITOR_QUERY_TIMEOUT, default_scale, emit_tty_osc_color, finalize_monitors, parse_ppm_p6,
    run_display_cmd, sanitize_refresh_hz, sanitize_scale,
};
use crate::probe::{AppearanceBackend, LinuxNamespaceProbe};
use crate::command::{CMD_TIMEOUT, PROBE_TIMEOUT, command_in_path, run_cmd_capture};
use s2_engine::S2Error;
use s2_spec::DisplayMonitorRecord;
use serde::Deserialize;

/// Hyprland Wayland compositor sub-adapter (`hyprctl` + `grim` + `swww`/`hyprpaper`).
pub struct HyprlandDesktop;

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
    #[serde(default = "default_scale")]
    scale: f64,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    disabled: bool,
}

/// Parses JSON output from `hyprctl monitors -j` into deterministic [`DisplayMonitorRecord`]s.
pub fn parse_hyprctl_monitors_json(raw: &str) -> Result<Vec<DisplayMonitorRecord>, String> {
    let entries: Vec<HyprctlMonitorEntry> = serde_json::from_str(raw)
        .map_err(|e| format!("failed to parse hyprctl monitors JSON: {e}"))?;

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

/// Captures a Wayland display frame via `grim -t ppm [-o <output>] -`.
pub(crate) fn capture_wayland_grim(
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

impl LinuxDesktopAdapter for HyprlandDesktop {
    fn id(&self) -> &'static str {
        "hyprland"
    }

    fn appearance_backend(&self) -> AppearanceBackend {
        AppearanceBackend::Hyprland
    }

    fn list_monitors(&self, probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
        if !probe.wayland || !command_in_path("hyprctl") {
            return Vec::new();
        }
        if let Ok(out) = run_display_cmd(
            "hyprctl",
            &["monitors", "-j"],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        ) && out.success
            && let Ok(text) = std::str::from_utf8(&out.stdout)
            && let Ok(mons) = parse_hyprctl_monitors_json(text)
        {
            return mons;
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
        if command_in_path("swww")
            && let Ok(out) = run_cmd_capture("swww", &["query"], PROBE_TIMEOUT)
            && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some((_, img)) = line.split_once("image:") {
                    let clean = img.trim();
                    if !clean.is_empty() {
                        return (clean.to_owned(), fallback_fit.to_owned());
                    }
                }
            }
        }
        (fallback_path.to_owned(), fallback_fit.to_owned())
    }

    fn read_color(&self, _is_bg: bool, fallback: &str) -> String {
        fallback.to_owned()
    }

    fn set_theme(&self, theme: &str, dry_run: bool) -> Result<String, S2Error> {
        set_gsettings_color_scheme_best_effort(theme, dry_run)
    }

    fn set_wallpaper(&self, img_path: &str, _fit: &str, dry_run: bool) -> Result<String, S2Error> {
        let use_swww = command_in_path("swww");
        let native_action = if use_swww {
            format!("swww img {img_path}")
        } else {
            format!("hyprctl hyprpaper wallpaper ,{img_path}")
        };
        if !dry_run {
            let out = if use_swww {
                run_cmd_capture("swww", &["img", img_path], CMD_TIMEOUT)
            } else {
                let arg = format!(",{img_path}");
                run_cmd_capture("hyprctl", &["hyprpaper", "wallpaper", &arg], CMD_TIMEOUT)
            }
            .map_err(S2Error::Adapter)?;
            if !out.success {
                return Err(S2Error::Adapter(format!(
                    "`{native_action}` failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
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

        assert_eq!(
            build_grim_args(Some(&mons[1])),
            vec!["-t", "ppm", "-o", "HDMI-A-1", "-"]
        );
        assert_eq!(build_grim_args(None), vec!["-t", "ppm", "-"]);
    }

    #[test]
    fn hyprland_dry_run_appearance_actions() {
        let hypr = HyprlandDesktop;
        assert_eq!(
            hypr.set_theme("dark", true).unwrap(),
            "gsettings set org.gnome.desktop.interface color-scheme prefer-dark"
        );
        let wp = hypr.set_wallpaper("/tmp/w.png", "cover", true).unwrap();
        assert!(wp == "swww img /tmp/w.png" || wp == "hyprctl hyprpaper wallpaper ,/tmp/w.png");
        assert_eq!(
            hypr.set_color(true, "#112233", true).unwrap(),
            "OSC 11 ; #112233 (background color)"
        );
    }
}
