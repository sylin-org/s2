//! X11 / Xorg (and XWayland fallback) desktop sub-adapter:
//! - Monitor enumeration via `xrandr --query`
//! - Screenshot capture via ImageMagick `import` -> `ffmpeg -f x11grab`
//! - Generic X11 appearance (best-effort `gsettings` theme + OSC 10/11 colors)

use super::gnome::{read_gsettings_color_scheme_fallback, set_gsettings_color_scheme_best_effort};
use super::{
    CAPTURE_TIMEOUT, LinuxDesktopAdapter, MAX_CAPTURE_BYTES, MAX_MONITOR_TEXT_BYTES,
    MONITOR_QUERY_TIMEOUT, detect_display_env, emit_tty_osc_color, finalize_monitors, parse_ppm_p6,
    run_display_cmd,
};
use crate::probe::{AppearanceBackend, LinuxNamespaceProbe};
use crate::command::command_in_path;
use s2_engine::S2Error;
use s2_spec::DisplayMonitorRecord;

/// X11 / Xorg desktop sub-adapter (`xrandr` + `import` / `ffmpeg -f x11grab`).
pub struct X11Desktop;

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

impl LinuxDesktopAdapter for X11Desktop {
    fn id(&self) -> &'static str {
        "x11"
    }

    fn appearance_backend(&self) -> AppearanceBackend {
        AppearanceBackend::GenericDesktop
    }

    fn list_monitors(&self, probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
        if !probe.x11 || !command_in_path("xrandr") {
            return Vec::new();
        }
        if let Ok(out) = run_display_cmd(
            "xrandr",
            &["--query"],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        ) && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            return parse_xrandr_output(&text);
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
        if !probe.x11 {
            return Ok(None);
        }
        let has_import = command_in_path("import");
        let has_ffmpeg = command_in_path("ffmpeg");
        if !has_import && !has_ffmpeg {
            return Ok(None);
        }

        let (_, detected_x11, _) = detect_display_env();
        let display_env = detected_x11.unwrap_or_else(|| ":0.0".to_owned());
        if has_import {
            match capture_x11_import(target) {
                Ok(img) => Ok(Some(img)),
                Err(import_err) if has_ffmpeg => capture_x11_ffmpeg(&display_env, target)
                    .map(Some)
                    .map_err(|ff_err| {
                        S2Error::Adapter(format!("{import_err}; fallback {ff_err}"))
                    }),
                Err(import_err) => Err(S2Error::Adapter(import_err)),
            }
        } else {
            capture_x11_ffmpeg(&display_env, target)
                .map(Some)
                .map_err(S2Error::Adapter)
        }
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
        assert_eq!(
            mons.len(),
            3,
            "disconnected and disabled outputs must be omitted"
        );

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
    fn x11_capture_arg_builders_and_dry_run_appearance_actions() {
        let mons = parse_xrandr_output(
            "DP-1 connected primary 1920x1080+0+0\n   1920x1080 60.00*\nHDMI-1 connected 1280x720+1920+0\n   1280x720 60.00*\n",
        );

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

        let (ff_full_args, is_raw_full) = build_ffmpeg_x11grab_args("", None);
        assert!(!is_raw_full);
        assert!(ff_full_args.contains(&":0.0".to_owned()));
        assert!(ff_full_args.contains(&"ppm".to_owned()));

        let x11 = X11Desktop;
        assert_eq!(
            x11.set_color(true, "#223344", true).unwrap(),
            "OSC 11 ; #223344 (background color)"
        );
    }
}
