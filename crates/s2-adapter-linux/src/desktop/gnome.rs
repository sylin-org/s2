//! GNOME / Mutter desktop sub-adapter:
//! - Monitor enumeration via `org.gnome.Mutter.DisplayConfig.GetCurrentState`
//! - Screenshot capture via pure-Rust D-Bus `xdg-desktop-portal`
//! - Appearance read/write via `gsettings`

use super::dbus_portal::{self, GVariant, parse_gvariant};
use super::{
    LinuxDesktopAdapter, MAX_MONITOR_TEXT_BYTES, MONITOR_QUERY_TIMEOUT, emit_tty_osc_color,
    finalize_monitors, run_display_cmd, sanitize_refresh_hz, sanitize_scale, strip_file_uri,
};
use crate::command::{CMD_TIMEOUT, PROBE_TIMEOUT, command_in_path, run_cmd_capture};
use crate::probe::{AppearanceBackend, LinuxNamespaceProbe};
use s2_engine::S2Error;
use s2_spec::{DisplayMonitorRecord, normalize_color_token};
use std::collections::HashMap;

/// GNOME / GTK desktop sub-adapter (`Mutter.DisplayConfig` + `xdg-desktop-portal` + `gsettings`).
pub struct GnomeDesktop;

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

pub(crate) fn unquote_gsettings(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(trimmed)
        .to_owned()
}

pub(crate) fn map_gnome_fit_to_s2(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "zoom" => "cover",
        "scaled" => "contain",
        "stretched" => "fill",
        "wallpaper" => "tile",
        "centered" => "center",
        "spanned" => "span",
        _ => "cover",
    }
    .to_owned()
}

pub(crate) fn map_s2_fit_to_gnome(fit: &str) -> &'static str {
    match fit {
        "cover" => "zoom",
        "contain" => "scaled",
        "fill" => "stretched",
        "tile" => "wallpaper",
        "center" => "centered",
        "span" => "spanned",
        _ => "zoom",
    }
}

pub(crate) fn gsettings_get(schema: &str, key: &str) -> Option<String> {
    let out = run_cmd_capture("gsettings", &["get", schema, key], PROBE_TIMEOUT).ok()?;
    if !out.success {
        return None;
    }
    Some(unquote_gsettings(&String::from_utf8_lossy(&out.stdout)))
}

/// Shared best-effort `gsettings` color-scheme reader for generic Wayland/X11/Hyprland setups.
pub(crate) fn read_gsettings_color_scheme_fallback(fallback: &str) -> String {
    if command_in_path("gsettings")
        && let Some(scheme) = gsettings_get("org.gnome.desktop.interface", "color-scheme")
    {
        return if scheme.to_ascii_lowercase().contains("dark") {
            "dark".into()
        } else {
            "light".into()
        };
    }
    fallback.to_owned()
}

/// Shared best-effort `gsettings` color-scheme setter for generic Wayland/X11/Hyprland setups.
pub(crate) fn set_gsettings_color_scheme_best_effort(
    theme: &str,
    dry_run: bool,
) -> Result<String, S2Error> {
    let scheme = if theme == "dark" {
        "prefer-dark"
    } else {
        "prefer-light"
    };
    let native_action = format!("gsettings set org.gnome.desktop.interface color-scheme {scheme}");
    if !dry_run && command_in_path("gsettings") {
        let _ = run_cmd_capture(
            "gsettings",
            &["set", "org.gnome.desktop.interface", "color-scheme", scheme],
            CMD_TIMEOUT,
        );
    }
    Ok(native_action)
}

impl LinuxDesktopAdapter for GnomeDesktop {
    fn id(&self) -> &'static str {
        "gnome"
    }

    fn appearance_backend(&self) -> AppearanceBackend {
        AppearanceBackend::GnomeGsettings
    }

    fn list_monitors(&self, probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
        if !probe.wayland || !command_in_path("gdbus") {
            return Vec::new();
        }
        if let Ok(out) = run_display_cmd(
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
        ) && out.success
        {
            let text = String::from_utf8_lossy(&out.stdout);
            return parse_mutter_display_config(&text);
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
        let has_portal =
            dbus_portal::resolve_dbus_session_socket_path().is_some() || command_in_path("gdbus");
        if !has_portal {
            return Ok(None);
        }
        dbus_portal::capture_via_xdg_portal(host, monitors, target).map(Some)
    }

    fn read_theme(&self, fallback: &str) -> String {
        if let Some(scheme) = gsettings_get("org.gnome.desktop.interface", "color-scheme") {
            if scheme.to_ascii_lowercase().contains("dark") {
                return "dark".into();
            }
            if scheme.to_ascii_lowercase().contains("light") {
                return "light".into();
            }
        }
        if let Some(gtk) = gsettings_get("org.gnome.desktop.interface", "gtk-theme") {
            return if gtk.to_ascii_lowercase().contains("dark") {
                "dark".into()
            } else {
                "light".into()
            };
        }
        fallback.to_owned()
    }

    fn read_wallpaper(&self, fallback_path: &str, fallback_fit: &str) -> (String, String) {
        let dark_uri = gsettings_get("org.gnome.desktop.background", "picture-uri-dark")
            .filter(|s| !s.is_empty());
        let uri = dark_uri
            .or_else(|| gsettings_get("org.gnome.desktop.background", "picture-uri"))
            .map(|s| strip_file_uri(&s))
            .unwrap_or_else(|| fallback_path.to_owned());
        let fit = gsettings_get("org.gnome.desktop.background", "picture-options")
            .map(|s| map_gnome_fit_to_s2(&s))
            .unwrap_or_else(|| fallback_fit.to_owned());
        (uri, fit)
    }

    fn read_color(&self, is_bg: bool, fallback: &str) -> String {
        if is_bg
            && let Some(raw) = gsettings_get("org.gnome.desktop.background", "primary-color")
            && let Ok(hex) = normalize_color_token(&raw)
        {
            return hex;
        }
        fallback.to_owned()
    }

    fn set_theme(&self, theme: &str, dry_run: bool) -> Result<String, S2Error> {
        let scheme = if theme == "dark" {
            "prefer-dark"
        } else {
            "prefer-light"
        };
        let native_action =
            format!("gsettings set org.gnome.desktop.interface color-scheme {scheme}");
        if !dry_run {
            let out = run_cmd_capture(
                "gsettings",
                &["set", "org.gnome.desktop.interface", "color-scheme", scheme],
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

    fn set_wallpaper(&self, img_path: &str, fit: &str, dry_run: bool) -> Result<String, S2Error> {
        let uri = if img_path.starts_with("file://") {
            img_path.to_owned()
        } else {
            format!("file://{img_path}")
        };
        let gnome_fit = map_s2_fit_to_gnome(fit);
        let native_action = format!(
            "gsettings set org.gnome.desktop.background picture-uri {uri} && picture-options {gnome_fit}"
        );
        if !dry_run {
            for key in ["picture-uri", "picture-uri-dark"] {
                let out = run_cmd_capture(
                    "gsettings",
                    &["set", "org.gnome.desktop.background", key, &uri],
                    CMD_TIMEOUT,
                )
                .map_err(S2Error::Adapter)?;
                if !out.success {
                    return Err(S2Error::Adapter(format!(
                        "gsettings set {key} failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
            }
            let _ = run_cmd_capture(
                "gsettings",
                &[
                    "set",
                    "org.gnome.desktop.background",
                    "picture-options",
                    gnome_fit,
                ],
                CMD_TIMEOUT,
            );
        }
        Ok(native_action)
    }

    fn set_color(&self, is_bg: bool, hex: &str, dry_run: bool) -> Result<String, S2Error> {
        if is_bg {
            let native_action =
                format!("gsettings set org.gnome.desktop.background primary-color '{hex}'");
            if !dry_run {
                let out = run_cmd_capture(
                    "gsettings",
                    &["set", "org.gnome.desktop.background", "primary-color", hex],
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
        } else {
            let native_action = format!("OSC 10 ; {hex} (foreground color)");
            if !dry_run {
                emit_tty_osc_color(10, hex);
            }
            Ok(native_action)
        }
    }
}

// ============================================================================
// UNIT TESTS (PURE RUST — RUNS ON BOTH WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            multi.len(),
            2,
            "inactive monitors without is-current must be skipped"
        );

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
    fn gnome_appearance_helpers_and_dry_run_actions() {
        assert_eq!(unquote_gsettings("'prefer-dark'\n"), "prefer-dark");
        assert_eq!(unquote_gsettings("\"zoom\""), "zoom");
        assert_eq!(map_gnome_fit_to_s2("scaled"), "contain");
        assert_eq!(map_s2_fit_to_gnome("contain"), "scaled");
        assert_eq!(map_s2_fit_to_gnome("fill"), "stretched");

        let gnome = GnomeDesktop;
        assert_eq!(
            gnome.set_theme("dark", true).unwrap(),
            "gsettings set org.gnome.desktop.interface color-scheme prefer-dark"
        );
        assert_eq!(
            gnome
                .set_wallpaper("/home/user/bg.png", "contain", true)
                .unwrap(),
            "gsettings set org.gnome.desktop.background picture-uri file:///home/user/bg.png && picture-options scaled"
        );
        assert_eq!(
            gnome.set_color(true, "#1e1e2e", true).unwrap(),
            "gsettings set org.gnome.desktop.background primary-color '#1e1e2e'"
        );
        assert_eq!(
            gnome.set_color(false, "#cdd6f4", true).unwrap(),
            "OSC 10 ; #cdd6f4 (foreground color)"
        );
    }
}
