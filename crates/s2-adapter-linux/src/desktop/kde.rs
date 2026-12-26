//! KDE Plasma desktop sub-adapter:
//! - Monitor enumeration via `kscreen-doctor -j`
//! - Screenshot capture via `spectacle` (`.ppm` fast-path + `.png` fallback)
//! - Appearance read/write via `kdeglobals` (`kreadconfig`/`kwriteconfig`), `plasma-apply-colorscheme`,
//!   `plasma-apply-wallpaperimage`, and BT.709 luminance theme fallback

use super::{
    CAPTURE_TIMEOUT, LinuxDesktopAdapter, MAX_CAPTURE_BYTES, MAX_MONITOR_TEXT_BYTES,
    MONITOR_QUERY_TIMEOUT, TempCaptureFile, default_scale, finalize_monitors,
    maybe_crop_to_monitor, parse_ppm_p6, read_bounded_file, run_display_cmd, sanitize_refresh_hz,
    sanitize_scale, strip_file_uri,
};
use crate::probe::{AppearanceBackend, LinuxNamespaceProbe};
use crate::command::{CMD_TIMEOUT, PROBE_TIMEOUT, command_in_path, non_empty_env, run_cmd_capture};
use s2_engine::S2Error;
use s2_spec::DisplayMonitorRecord;
use serde::Deserialize;
use std::fs;
use std::path::Path;

/// KDE Plasma 5/6 desktop sub-adapter (`kscreen-doctor` + `spectacle` + `kdeglobals`).
pub struct KdePlasmaDesktop;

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
    #[serde(default = "default_scale")]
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

pub(crate) fn capture_wayland_spectacle(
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

pub(crate) fn parse_kde_rgb_triplet(raw: &str) -> Option<String> {
    let mut parts = raw.trim().split(',');
    let r: u8 = parts.next()?.trim().parse().ok()?;
    let g: u8 = parts.next()?.trim().parse().ok()?;
    let b: u8 = parts.next()?.trim().parse().ok()?;
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

pub(crate) fn hex_to_kde_rgb(hex: &str) -> Option<String> {
    let clean = hex.trim().strip_prefix('#')?;
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some(format!("{r},{g},{b}"))
}

pub(crate) fn kreadconfig_tool() -> &'static str {
    if command_in_path("kreadconfig6") {
        "kreadconfig6"
    } else {
        "kreadconfig5"
    }
}

pub(crate) fn kwriteconfig_tool() -> &'static str {
    if command_in_path("kwriteconfig6") {
        "kwriteconfig6"
    } else {
        "kwriteconfig5"
    }
}

/// Derives `"dark"` or `"light"` from a `#rrggbb` color using BT.709 luminance.
pub fn infer_theme_from_rgb_hex(hex: &str) -> Option<&'static str> {
    let clean = hex.trim().strip_prefix('#')?;
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()? as f64;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()? as f64;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()? as f64;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    Some(if luma < 128.0 { "dark" } else { "light" })
}

impl LinuxDesktopAdapter for KdePlasmaDesktop {
    fn id(&self) -> &'static str {
        "kde-plasma"
    }

    fn appearance_backend(&self) -> AppearanceBackend {
        AppearanceBackend::KdePlasma
    }

    fn list_monitors(&self, probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
        if !probe.graphical || !command_in_path("kscreen-doctor") {
            return Vec::new();
        }
        if let Ok(out) = run_display_cmd(
            "kscreen-doctor",
            &["-j"],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        ) && out.success
            && let Ok(text) = std::str::from_utf8(&out.stdout)
            && let Ok(mons) = parse_kscreen_doctor_json(text)
        {
            return mons;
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
        if !probe.wayland || !command_in_path("spectacle") {
            return Ok(None);
        }
        capture_wayland_spectacle(host, monitors, target).map(Some)
    }

    fn read_theme(&self, fallback: &str) -> String {
        if let Ok(out) = run_cmd_capture(
            kreadconfig_tool(),
            &[
                "--file",
                "kdeglobals",
                "--group",
                "General",
                "--key",
                "ColorScheme",
            ],
            PROBE_TIMEOUT,
        ) && out.success
        {
            let scheme = String::from_utf8_lossy(&out.stdout)
                .trim()
                .to_ascii_lowercase();
            if !scheme.is_empty() {
                return if scheme.contains("dark") {
                    "dark".into()
                } else {
                    "light".into()
                };
            }
        }
        // Plasma 6 often persists `ColorSchemeHash` without `ColorScheme`; derive light/dark
        // directly from `[Colors:Window] BackgroundNormal` luminance.
        if let Ok(out) = run_cmd_capture(
            kreadconfig_tool(),
            &[
                "--file",
                "kdeglobals",
                "--group",
                "Colors:Window",
                "--key",
                "BackgroundNormal",
            ],
            PROBE_TIMEOUT,
        ) && out.success
            && let Some(hex) = parse_kde_rgb_triplet(&String::from_utf8_lossy(&out.stdout))
            && let Some(inferred) = infer_theme_from_rgb_hex(&hex)
        {
            return inferred.into();
        }
        fallback.to_owned()
    }

    fn read_wallpaper(&self, fallback_path: &str, fallback_fit: &str) -> (String, String) {
        if let Some(home) = non_empty_env("HOME") {
            let cfg_path = Path::new(&home)
                .join(".config")
                .join("plasma-org.kde.plasma.desktop-appletsrc");
            if let Ok(content) = fs::read_to_string(cfg_path) {
                for line in content.lines() {
                    if let Some(val) = line.trim().strip_prefix("Image=") {
                        let clean = strip_file_uri(val.trim());
                        if !clean.is_empty() {
                            return (clean, fallback_fit.to_owned());
                        }
                    }
                }
            }
        }
        (fallback_path.to_owned(), fallback_fit.to_owned())
    }

    fn read_color(&self, is_bg: bool, fallback: &str) -> String {
        let key = if is_bg {
            "BackgroundNormal"
        } else {
            "ForegroundNormal"
        };
        if let Ok(out) = run_cmd_capture(
            kreadconfig_tool(),
            &[
                "--file",
                "kdeglobals",
                "--group",
                "Colors:Window",
                "--key",
                key,
            ],
            PROBE_TIMEOUT,
        ) && out.success
            && let Some(hex) = parse_kde_rgb_triplet(&String::from_utf8_lossy(&out.stdout))
        {
            return hex;
        }
        fallback.to_owned()
    }

    fn set_theme(&self, theme: &str, dry_run: bool) -> Result<String, S2Error> {
        let scheme = if theme == "dark" {
            "BreezeDark"
        } else {
            "BreezeLight"
        };
        let native_action = format!("plasma-apply-colorscheme {scheme}");
        if !dry_run {
            if command_in_path("plasma-apply-colorscheme") {
                let out =
                    run_cmd_capture("plasma-apply-colorscheme", &[scheme], CMD_TIMEOUT)
                        .map_err(S2Error::Adapter)?;
                if !out.success {
                    return Err(S2Error::Adapter(format!(
                        "`{native_action}` failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
            } else {
                let out = run_cmd_capture(
                    kwriteconfig_tool(),
                    &[
                        "--file",
                        "kdeglobals",
                        "--group",
                        "General",
                        "--key",
                        "ColorScheme",
                        scheme,
                    ],
                    CMD_TIMEOUT,
                )
                .map_err(S2Error::Adapter)?;
                if !out.success {
                    return Err(S2Error::Adapter(format!(
                        "kwriteconfig ColorScheme failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
            }
        }
        Ok(native_action)
    }

    fn set_wallpaper(&self, img_path: &str, _fit: &str, dry_run: bool) -> Result<String, S2Error> {
        let native_action = format!("plasma-apply-wallpaperimage {img_path}");
        if !dry_run {
            let out = run_cmd_capture("plasma-apply-wallpaperimage", &[img_path], CMD_TIMEOUT)
                .map_err(S2Error::Adapter)?;
            if !out.success {
                return Err(S2Error::Adapter(format!(
                    "plasma-apply-wallpaperimage failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
        }
        Ok(native_action)
    }

    fn set_color(&self, is_bg: bool, hex: &str, dry_run: bool) -> Result<String, S2Error> {
        let key = if is_bg {
            "BackgroundNormal"
        } else {
            "ForegroundNormal"
        };
        let rgb = hex_to_kde_rgb(hex).unwrap_or_else(|| "0,0,0".into());
        let tool = kwriteconfig_tool();
        let native_action =
            format!("{tool} --file kdeglobals --group Colors:Window --key {key} {rgb}");
        if !dry_run {
            let out = run_cmd_capture(
                tool,
                &[
                    "--file",
                    "kdeglobals",
                    "--group",
                    "Colors:Window",
                    "--key",
                    key,
                    &rgb,
                ],
                CMD_TIMEOUT,
            )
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
}

// ============================================================================
// UNIT TESTS (PURE RUST — RUNS ON BOTH WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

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
    fn kde_appearance_helpers_and_dry_run_actions() {
        assert_eq!(parse_kde_rgb_triplet("32, 35, 38"), Some("#202326".into()));
        assert_eq!(hex_to_kde_rgb("#202326"), Some("32,35,38".into()));
        assert_eq!(infer_theme_from_rgb_hex("#202326"), Some("dark"));
        assert_eq!(infer_theme_from_rgb_hex("#eff0f1"), Some("light"));
        assert_eq!(infer_theme_from_rgb_hex("invalid"), None);

        let kde = KdePlasmaDesktop;
        assert_eq!(
            kde.set_theme("dark", true).unwrap(),
            "plasma-apply-colorscheme BreezeDark"
        );
        assert_eq!(
            kde.set_theme("light", true).unwrap(),
            "plasma-apply-colorscheme BreezeLight"
        );
        assert_eq!(
            kde.set_wallpaper("/home/user/wall.jpg", "cover", true)
                .unwrap(),
            "plasma-apply-wallpaperimage /home/user/wall.jpg"
        );
        let bg_action = kde.set_color(true, "#202326", true).unwrap();
        assert!(bg_action.contains("--file kdeglobals --group Colors:Window --key BackgroundNormal 32,35,38"));
    }
}
