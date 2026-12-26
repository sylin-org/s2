use crate::elapsed_ms;
use crate::win32_util::{OwnedRegKey, from_wide_slice, read_reg_string, read_reg_u32, to_wide};
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceReceipt, NamespaceSensitivity,
    NamespaceValue, normalize_color_token,
};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::Path;
use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_DESKTOP, COLOR_HIGHLIGHT, GetSysColor, SetSysColors};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCreateKeyExW, RegSetValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE,
    SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageTimeoutW,
    SystemParametersInfoW, WM_SETTINGCHANGE,
};
use windows::core::PCWSTR;

pub const APPEARANCE_BACKEND: &str = "windows/dwm+desktop";

/// Parses a `#rrggbb` normalized hex color string into `(r, g, b)` bytes.
pub(crate) fn parse_hex_rgb(hex: &str) -> Result<(u8, u8, u8), S2Error> {
    let h = hex.strip_prefix('#').unwrap_or(hex);
    if h.len() != 6 {
        return Err(S2Error::Adapter(format!("malformed hex color `{hex}`")));
    }
    let r = u8::from_str_radix(&h[0..2], 16)
        .map_err(|_| S2Error::Adapter(format!("invalid red channel in `{hex}`")))?;
    let g = u8::from_str_radix(&h[2..4], 16)
        .map_err(|_| S2Error::Adapter(format!("invalid green channel in `{hex}`")))?;
    let b = u8::from_str_radix(&h[4..6], 16)
        .map_err(|_| S2Error::Adapter(format!("invalid blue channel in `{hex}`")))?;
    Ok((r, g, b))
}

fn write_reg_u32(root: HKEY, subkey: &str, value_name: &str, data: u32) -> Result<(), S2Error> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened handle.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegCreateKeyExW(`{subkey}`) failed: {status:?}"
        )));
    }
    let _guard = OwnedRegKey(hkey);
    let bytes = data.to_le_bytes();
    // SAFETY: `hkey` is open for `KEY_SET_VALUE`, `value_w` is NUL-terminated, `bytes` is 4 bytes.
    let status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            Some(0),
            REG_DWORD,
            Some(&bytes),
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegSetValueExW(`{subkey}\\{value_name}`) failed: {status:?}"
        )));
    }
    Ok(())
}

fn write_reg_string(root: HKEY, subkey: &str, value_name: &str, data: &str) -> Result<(), S2Error> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);
    let data_w = to_wide(data);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16; `hkey` receives the opened handle.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegCreateKeyExW(`{subkey}`) failed: {status:?}"
        )));
    }
    let _guard = OwnedRegKey(hkey);
    // SAFETY: `data_w` is a valid slice of `u16`; viewing its raw bytes as `&[u8]` is safe.
    let byte_slice =
        unsafe { std::slice::from_raw_parts(data_w.as_ptr().cast::<u8>(), data_w.len() * 2) };
    // SAFETY: `hkey` is open for `KEY_SET_VALUE`, `value_w` is NUL-terminated, `byte_slice` is valid.
    let status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            Some(0),
            REG_SZ,
            Some(byte_slice),
        )
    };
    if status.is_err() {
        return Err(S2Error::Adapter(format!(
            "RegSetValueExW(`{subkey}\\{value_name}`) failed: {status:?}"
        )));
    }
    Ok(())
}

fn broadcast_setting_change(section: &str) {
    let section_w = to_wide(section);
    // SAFETY: `section_w` stays alive for the duration of the synchronous `SendMessageTimeoutW` call.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(section_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            2_000,
            None,
        );
    }
}

const PERSONALIZE_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const DESKTOP_SUBKEY: &str = "Control Panel\\Desktop";
const COLORS_SUBKEY: &str = "Control Panel\\Colors";
const DWM_SUBKEY: &str = "Software\\Microsoft\\Windows\\DWM";

fn read_theme() -> String {
    match read_reg_u32(HKEY_CURRENT_USER, PERSONALIZE_SUBKEY, "AppsUseLightTheme") {
        Some(0) => "dark".into(),
        _ => "light".into(),
    }
}

pub(crate) fn wallpaper_style_to_fit(style: &str, tile: &str) -> &'static str {
    if tile.trim() == "1" {
        return "tile";
    }
    match style.trim() {
        "10" => "cover",
        "6" => "contain",
        "2" => "fill",
        "22" => "span",
        "0" => "center",
        _ => "cover",
    }
}

pub(crate) fn fit_to_wallpaper_style(fit: &str) -> Option<(&'static str, &'static str)> {
    match fit {
        "cover" => Some(("10", "0")),
        "contain" => Some(("6", "0")),
        "fill" => Some(("2", "0")),
        "tile" => Some(("0", "1")),
        "center" => Some(("0", "0")),
        "span" => Some(("22", "0")),
        _ => None,
    }
}

fn read_wallpaper() -> (String, String) {
    let mut buf = vec![0u16; 1024];
    // SAFETY: `buf` is a writable UTF-16 buffer of length `buf.len()`.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let path = if ok.is_ok() {
        from_wide_slice(&buf)
    } else {
        read_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "Wallpaper").unwrap_or_default()
    };
    let style =
        read_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "WallpaperStyle").unwrap_or_default();
    let tile =
        read_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "TileWallpaper").unwrap_or_default();
    let fit = wallpaper_style_to_fit(&style, &tile).to_owned();
    (path, fit)
}

fn format_colorref(cr: u32) -> String {
    let r = cr & 0xFF;
    let g = (cr >> 8) & 0xFF;
    let b = (cr >> 16) & 0xFF;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn read_background_color() -> String {
    // SAFETY: `GetSysColor` is a pure read-only Win32 query.
    let cr = unsafe { GetSysColor(COLOR_DESKTOP) };
    format_colorref(cr)
}

fn read_foreground_color() -> String {
    if let Some(abgr) = read_reg_u32(HKEY_CURRENT_USER, DWM_SUBKEY, "AccentColor") {
        return format_colorref(abgr);
    }
    if let Some(argb) = read_reg_u32(HKEY_CURRENT_USER, DWM_SUBKEY, "ColorizationColor") {
        let r = (argb >> 16) & 0xFF;
        let g = (argb >> 8) & 0xFF;
        let b = argb & 0xFF;
        return format!("#{r:02x}{g:02x}{b:02x}");
    }
    // SAFETY: `GetSysColor` is a pure read-only Win32 query.
    let cr = unsafe { GetSysColor(COLOR_HIGHLIGHT) };
    format_colorref(cr)
}

/// Strips the Windows verbatim path prefix `\\?\` from drive paths so `SystemParametersInfoW`
/// and Explorer accept the canonicalized path cleanly.
fn clean_canonical_windows_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        if let Some(unc) = stripped.strip_prefix(r"UNC\") {
            format!(r"\\{unc}")
        } else {
            stripped.to_owned()
        }
    } else {
        s.into_owned()
    }
}

pub fn get_appearance_subtree() -> Result<NamespaceReadReport, S2Error> {
    let theme = read_theme();
    let (bg_image, bg_fit) = read_wallpaper();
    let bg_color = read_background_color();
    let fg_color = read_foreground_color();

    let mut entries = BTreeMap::new();
    entries.insert("theme".into(), serde_json::json!(theme));
    entries.insert("background_image".into(), serde_json::json!(bg_image));
    entries.insert("background_fit".into(), serde_json::json!(bg_fit));
    entries.insert("background_color".into(), serde_json::json!(bg_color));
    entries.insert("foreground_color".into(), serde_json::json!(fg_color));

    Ok(NamespaceReadReport {
        namespace: "system.appearance".into(),
        kind: NamespaceKind::Subtree,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Control,
        backend: APPEARANCE_BACKEND.into(),
        value: NamespaceValue::Subtree { entries },
    })
}

pub fn get_theme_report() -> Result<NamespaceReadReport, S2Error> {
    Ok(NamespaceReadReport {
        namespace: "system.appearance.theme".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Control,
        backend: APPEARANCE_BACKEND.into(),
        value: NamespaceValue::String {
            value: read_theme(),
        },
    })
}

pub fn get_wallpaper_report() -> Result<NamespaceReadReport, S2Error> {
    let (path, fit) = read_wallpaper();
    Ok(NamespaceReadReport {
        namespace: "system.appearance.background.image".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Control,
        backend: APPEARANCE_BACKEND.into(),
        value: NamespaceValue::Path {
            value: path,
            fit: Some(fit),
        },
    })
}

pub fn get_background_color_report() -> Result<NamespaceReadReport, S2Error> {
    Ok(NamespaceReadReport {
        namespace: "system.appearance.background.color".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Control,
        backend: APPEARANCE_BACKEND.into(),
        value: NamespaceValue::Color {
            value: read_background_color(),
        },
    })
}

pub fn get_foreground_color_report() -> Result<NamespaceReadReport, S2Error> {
    Ok(NamespaceReadReport {
        namespace: "system.appearance.foreground.color".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Rw,
        sensitivity: NamespaceSensitivity::Control,
        backend: APPEARANCE_BACKEND.into(),
        value: NamespaceValue::Color {
            value: read_foreground_color(),
        },
    })
}

pub fn set_theme(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let raw_val = args.first().ok_or_else(|| S2Error::Parse {
        message: "missing theme value for `system.appearance.theme`".into(),
        hint: "Valid values: `dark` | `light` | `toggle`.".into(),
    })?;
    let prev = read_theme();
    let target = match raw_val.trim().to_ascii_lowercase().as_str() {
        "dark" => "dark",
        "light" => "light",
        "toggle" => {
            if prev == "dark" {
                "light"
            } else {
                "dark"
            }
        }
        _ => {
            return Err(S2Error::Query {
                domain: "system.appearance.theme".into(),
                message: format!("invalid theme `{raw_val}`"),
                hint: "Valid values for `system.appearance.theme`: dark | light | toggle".into(),
            });
        }
    };
    let dword: u32 = if target == "light" { 1 } else { 0 };

    if !dry_run {
        write_reg_u32(
            HKEY_CURRENT_USER,
            PERSONALIZE_SUBKEY,
            "AppsUseLightTheme",
            dword,
        )?;
        write_reg_u32(
            HKEY_CURRENT_USER,
            PERSONALIZE_SUBKEY,
            "SystemUsesLightTheme",
            dword,
        )?;
        broadcast_setting_change("ImmersiveColorSet");
    }

    Ok(NamespaceReceipt {
        namespace: "system.appearance.theme".into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: APPEARANCE_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!(prev)),
        current: Some(serde_json::json!(target)),
        message: format!(
            "{} desktop theme -> `{target}`",
            if dry_run {
                "Dry-run plan: would set"
            } else {
                "Set"
            }
        ),
        native_action: Some(format!(
            "HKCU\\{PERSONALIZE_SUBKEY} AppsUseLightTheme={dword}, SystemUsesLightTheme={dword} + WM_SETTINGCHANGE(ImmersiveColorSet)"
        )),
        inspect_cmd: Some("s2 get system.appearance.theme".into()),
    })
}

pub fn set_wallpaper(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let raw_path = args.first().ok_or_else(|| S2Error::Parse {
        message: "missing image path for `system.appearance.background.image`".into(),
        hint: "Example: `s2 set appearance.background.image wallpaper.jpg cover`".into(),
    })?;
    let fit = args
        .get(1)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "cover".to_owned());
    let (style_str, tile_str) = fit_to_wallpaper_style(&fit).ok_or_else(|| S2Error::Query {
        domain: "system.appearance.background.image".into(),
        message: format!("invalid wallpaper fit mode `{fit}`"),
        hint: "Valid fit values: cover | contain | fill | tile | center | span".into(),
    })?;

    let canonical = std::fs::canonicalize(raw_path).map_err(|e| S2Error::Query {
        domain: "system.appearance.background.image".into(),
        message: format!("wallpaper file `{raw_path}` not found or inaccessible: {e}"),
        hint: "Provide an existing image file path (e.g. `.jpg`, `.png`, `.bmp`).".into(),
    })?;
    if !canonical.is_file() {
        return Err(S2Error::Query {
            domain: "system.appearance.background.image".into(),
            message: format!("wallpaper path `{raw_path}` is not a regular file"),
            hint: "Provide a path to an image file.".into(),
        });
    }
    let abs_path = clean_canonical_windows_path(&canonical);
    let (prev_path, prev_fit) = read_wallpaper();

    if !dry_run {
        write_reg_string(
            HKEY_CURRENT_USER,
            DESKTOP_SUBKEY,
            "WallpaperStyle",
            style_str,
        )?;
        write_reg_string(HKEY_CURRENT_USER, DESKTOP_SUBKEY, "TileWallpaper", tile_str)?;
        let wide_path = to_wide(&abs_path);
        // SAFETY: `wide_path` is NUL-terminated UTF-16 and lives across `SystemParametersInfoW`.
        unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(wide_path.as_ptr() as *mut c_void),
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            )
        }
        .map_err(|e| {
            S2Error::Adapter(format!(
                "SystemParametersInfoW(SPI_SETDESKWALLPAPER) failed: {e}"
            ))
        })?;
    }

    Ok(NamespaceReceipt {
        namespace: "system.appearance.background.image".into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: APPEARANCE_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!({ "value": prev_path, "fit": prev_fit })),
        current: Some(serde_json::json!({ "value": abs_path, "fit": fit })),
        message: format!(
            "{} wallpaper image -> `{abs_path}` (fit={fit})",
            if dry_run {
                "Dry-run plan: would set"
            } else {
                "Set"
            }
        ),
        native_action: Some(format!(
            "WallpaperStyle={style_str}, TileWallpaper={tile_str} + SystemParametersInfoW(SPI_SETDESKWALLPAPER, `{abs_path}`)"
        )),
        inspect_cmd: Some("s2 get system.appearance.background.image".into()),
    })
}

pub fn set_background_color(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let raw_color = args.first().ok_or_else(|| S2Error::Parse {
        message: "missing color value for `system.appearance.background.color`".into(),
        hint: "Example: `s2 set appearance.background.color 1e1e2e`".into(),
    })?;
    let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
        domain: "system.appearance.background.color".into(),
        message: msg,
        hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`slate`)."
            .into(),
    })?;
    let (r, g, b) = parse_hex_rgb(&hex)?;
    let prev = read_background_color();
    let rgb_reg = format!("{r} {g} {b}");
    let colorref = COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16));

    if !dry_run {
        write_reg_string(HKEY_CURRENT_USER, COLORS_SUBKEY, "Background", &rgb_reg)?;
        let elem = [COLOR_DESKTOP.0];
        let colors = [colorref];
        // SAFETY: Both arrays have length 1 matching `celements = 1`.
        unsafe { SetSysColors(1, elem.as_ptr(), colors.as_ptr()) }
            .map_err(|e| S2Error::Adapter(format!("SetSysColors(COLOR_DESKTOP) failed: {e}")))?;
    }

    Ok(NamespaceReceipt {
        namespace: "system.appearance.background.color".into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: APPEARANCE_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!(prev)),
        current: Some(serde_json::json!(hex)),
        message: format!(
            "{} desktop background color -> `{hex}`",
            if dry_run {
                "Dry-run plan: would set"
            } else {
                "Set"
            }
        ),
        native_action: Some(format!(
            "HKCU\\{COLORS_SUBKEY}\\Background=\"{rgb_reg}\" + SetSysColors(COLOR_DESKTOP, {hex})"
        )),
        inspect_cmd: Some("s2 get system.appearance.background.color".into()),
    })
}

pub fn set_foreground_color(args: &[String], dry_run: bool) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let raw_color = args.first().ok_or_else(|| S2Error::Parse {
        message: "missing color value for `system.appearance.foreground.color`".into(),
        hint: "Example: `s2 set appearance.foreground.color ffffff`".into(),
    })?;
    let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
        domain: "system.appearance.foreground.color".into(),
        message: msg,
        hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`white`)."
            .into(),
    })?;
    let (r, g, b) = parse_hex_rgb(&hex)?;
    let prev = read_foreground_color();
    let abgr: u32 = 0xFF00_0000 | (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);

    if !dry_run {
        write_reg_u32(HKEY_CURRENT_USER, DWM_SUBKEY, "AccentColor", abgr)?;
        broadcast_setting_change("ImmersiveColorSet");
    }

    Ok(NamespaceReceipt {
        namespace: "system.appearance.foreground.color".into(),
        verb: "set".into(),
        dry_run,
        outcome: if dry_run {
            "planned_dry_run"
        } else {
            "applied"
        }
        .into(),
        backend: APPEARANCE_BACKEND.into(),
        elevation_required: false,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!(prev)),
        current: Some(serde_json::json!(hex)),
        message: format!(
            "{} desktop foreground/accent color -> `{hex}`",
            if dry_run {
                "Dry-run plan: would set"
            } else {
                "Set"
            }
        ),
        native_action: Some(format!(
            "HKCU\\{DWM_SUBKEY}\\AccentColor=0x{abgr:08X} + WM_SETTINGCHANGE(ImmersiveColorSet)"
        )),
        inspect_cmd: Some("s2 get system.appearance.foreground.color".into()),
    })
}
