use crate::capabilities::capability_unavailable;
use crate::probe::LinuxNamespaceProbe;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespacePath, NamespaceReadReport, NamespaceReceipt,
    NamespaceSensitivity, NamespaceValue, normalize_color_token,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

/// Stateful TTY/fallback appearance colors (used on headless TTY hosts and generic desktops).
#[derive(Clone, Debug)]
pub struct TtyAppearanceState {
    pub background_color: String,
    pub foreground_color: String,
    pub theme: String,
    pub background_image: String,
    pub background_fit: String,
}

impl Default for TtyAppearanceState {
    fn default() -> Self {
        let (fg, bg) = parse_colorfgbg_env(std::env::var("COLORFGBG").ok().as_deref());
        Self {
            background_color: bg,
            foreground_color: fg,
            theme: "dark".to_owned(),
            background_image: String::new(),
            background_fit: "cover".to_owned(),
        }
    }
}

fn parse_colorfgbg_env(raw: Option<&str>) -> (String, String) {
    // Typical `COLORFGBG="15;0"` (white fg on black bg) or `"0;15"` (black fg on white bg).
    if let Some(val) = raw {
        let parts: Vec<&str> = val.split(';').collect();
        if let (Some(fg_s), Some(bg_s)) = (parts.first(), parts.last())
            && let (Ok(fg), Ok(bg)) = (fg_s.trim().parse::<u8>(), bg_s.trim().parse::<u8>())
        {
            return (ansi_index_to_hex(fg), ansi_index_to_hex(bg));
        }
    }
    ("#ffffff".to_owned(), "#000000".to_owned())
}

fn ansi_index_to_hex(idx: u8) -> String {
    match idx {
        0 => "#000000",
        1 => "#800000",
        2 => "#008000",
        3 => "#808000",
        4 => "#000080",
        5 => "#800080",
        6 => "#008080",
        7 => "#c0c0c0",
        8 => "#808080",
        9 => "#ff0000",
        10 => "#00ff00",
        11 => "#ffff00",
        12 => "#0000ff",
        13 => "#ff00ff",
        14 => "#00ffff",
        _ => "#ffffff",
    }
    .to_owned()
}

pub(crate) fn get_appearance_namespace(
    probe: &LinuxNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let backend = probe.appearance.label().to_owned();
    let state = tty_state.lock().map(|g| g.clone()).unwrap_or_default();

    if !probe.appearance.is_desktop() {
        // Headless / TTY graded capability lattice: ONLY background.color and foreground.color.
        return match path.canonical.as_str() {
            "system.appearance" => {
                let mut entries = BTreeMap::new();
                entries.insert("background.color".into(), json!(state.background_color));
                entries.insert("foreground.color".into(), json!(state.foreground_color));
                Ok(NamespaceReadReport {
                    namespace: "system.appearance".into(),
                    kind: NamespaceKind::Subtree,
                    access: NamespaceAccess::Ro,
                    sensitivity: NamespaceSensitivity::Control,
                    backend,
                    value: NamespaceValue::Subtree { entries },
                })
            }
            "system.appearance.background.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.background.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Color {
                    value: state.background_color,
                },
            }),
            "system.appearance.foreground.color" => Ok(NamespaceReadReport {
                namespace: "system.appearance.foreground.color".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Color {
                    value: state.foreground_color,
                },
            }),
            "system.appearance.theme" | "system.appearance.background.image" => {
                Err(capability_unavailable(
                    probe,
                    host,
                    &path.canonical,
                    "headless TTY session has no graphical desktop compositor (no DISPLAY/WAYLAND_DISPLAY)",
                ))
            }
            other => Err(capability_unavailable(
                probe,
                host,
                other,
                format!("appearance property `{other}` is not available in headless TTY mode"),
            )),
        };
    }

    let desktop = crate::desktop::resolve_desktop(probe);
    match path.canonical.as_str() {
        "system.appearance" => {
            let theme = desktop.read_theme(&state.theme);
            let (img, fit) = desktop.read_wallpaper(&state.background_image, &state.background_fit);
            let bg = desktop.read_color(true, &state.background_color);
            let fg = desktop.read_color(false, &state.foreground_color);
            let mut entries = BTreeMap::new();
            entries.insert("theme".into(), json!(theme));
            entries.insert("background.image".into(), json!({"value": img, "fit": fit}));
            entries.insert("background.color".into(), json!(bg));
            entries.insert("foreground.color".into(), json!(fg));
            Ok(NamespaceReadReport {
                namespace: "system.appearance".into(),
                kind: NamespaceKind::Subtree,
                access: NamespaceAccess::Ro,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Subtree { entries },
            })
        }
        "system.appearance.theme" => Ok(NamespaceReadReport {
            namespace: "system.appearance.theme".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::String {
                value: desktop.read_theme(&state.theme),
            },
        }),
        "system.appearance.background.image" => {
            let (img, fit) = desktop.read_wallpaper(&state.background_image, &state.background_fit);
            Ok(NamespaceReadReport {
                namespace: "system.appearance.background.image".into(),
                kind: NamespaceKind::Property,
                access: NamespaceAccess::Rw,
                sensitivity: NamespaceSensitivity::Control,
                backend,
                value: NamespaceValue::Path {
                    value: img,
                    fit: Some(fit),
                },
            })
        }
        "system.appearance.background.color" => Ok(NamespaceReadReport {
            namespace: "system.appearance.background.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Color {
                value: desktop.read_color(true, &state.background_color),
            },
        }),
        "system.appearance.foreground.color" => Ok(NamespaceReadReport {
            namespace: "system.appearance.foreground.color".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Rw,
            sensitivity: NamespaceSensitivity::Control,
            backend,
            value: NamespaceValue::Color {
                value: desktop.read_color(false, &state.foreground_color),
            },
        }),
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not registered on this host"),
        )),
    }
}

pub(crate) fn set_appearance_namespace(
    probe: &LinuxNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let backend = probe.appearance.label().to_owned();
    let outcome = if dry_run {
        "planned_dry_run"
    } else {
        "applied"
    };

    if !probe.appearance.is_desktop()
        && matches!(
            path.canonical.as_str(),
            "system.appearance.theme" | "system.appearance.background.image"
        )
    {
        return Err(capability_unavailable(
            probe,
            host,
            &path.canonical,
            "headless TTY session has no graphical desktop compositor (no DISPLAY/WAYLAND_DISPLAY)",
        ));
    }

    let desktop = crate::desktop::resolve_desktop(probe);
    match path.canonical.as_str() {
        "system.appearance.theme" => {
            let raw_val = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing theme value for `system.appearance.theme`".into(),
                hint: "Valid values: `dark` | `light`.".into(),
            })?;
            let theme = raw_val.trim().to_ascii_lowercase();
            if !matches!(theme.as_str(), "dark" | "light") {
                return Err(S2Error::Query {
                    domain: "system.appearance.theme".into(),
                    message: format!("invalid theme `{raw_val}`"),
                    hint: "Valid values for `system.appearance.theme`: dark | light".into(),
                });
            }
            let prev = tty_state
                .lock()
                .map(|g| desktop.read_theme(&g.theme))
                .unwrap_or_else(|_| "dark".into());

            let started = Instant::now();
            let native_action = desktop.set_theme(&theme, dry_run)?;
            if !dry_run && let Ok(mut g) = tty_state.lock() {
                g.theme = theme.clone();
            }

            Ok(NamespaceReceipt {
                namespace: "system.appearance.theme".into(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: if dry_run {
                    0
                } else {
                    started.elapsed().as_millis() as u64
                },
                previous: Some(json!(prev)),
                current: Some(json!(theme)),
                message: format!(
                    "{} desktop theme -> `{theme}`",
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.appearance.theme".into()),
            })
        }
        "system.appearance.background.image" => {
            let img_path = args.first().ok_or_else(|| S2Error::Parse {
                message: "missing image path for `system.appearance.background.image`".into(),
                hint: "Example: `s2 set appearance.background.image wallpaper.jpg cover`".into(),
            })?;
            let fit = args
                .get(1)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| "cover".to_owned());
            if !matches!(
                fit.as_str(),
                "cover" | "contain" | "fill" | "tile" | "center" | "span"
            ) {
                return Err(S2Error::Query {
                    domain: "system.appearance.background.image".into(),
                    message: format!("invalid wallpaper fit mode `{fit}`"),
                    hint: "Valid fit values: cover | contain | fill | tile | center | span".into(),
                });
            }

            let (prev_img, prev_fit) = tty_state
                .lock()
                .map(|g| desktop.read_wallpaper(&g.background_image, &g.background_fit))
                .unwrap_or_else(|_| (String::new(), "cover".into()));

            let started = Instant::now();
            let native_action = desktop.set_wallpaper(img_path, &fit, dry_run)?;
            if !dry_run && let Ok(mut g) = tty_state.lock() {
                g.background_image = img_path.clone();
                g.background_fit = fit.clone();
            }

            Ok(NamespaceReceipt {
                namespace: "system.appearance.background.image".into(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: if dry_run {
                    0
                } else {
                    started.elapsed().as_millis() as u64
                },
                previous: Some(json!({"value": prev_img, "fit": prev_fit})),
                current: Some(json!({"value": img_path, "fit": fit})),
                message: format!(
                    "{} wallpaper image -> `{img_path}` (fit={fit})",
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some("s2 get system.appearance.background.image".into()),
            })
        }
        "system.appearance.background.color" | "system.appearance.foreground.color" => {
            let is_bg = path.canonical == "system.appearance.background.color";
            let role = if is_bg { "background" } else { "foreground" };
            let raw_color = args.first().ok_or_else(|| S2Error::Parse {
                message: format!("missing color value for `{}`", path.canonical),
                hint: format!("Example: `s2 set appearance.{role}.color 1e1e2e`"),
            })?;
            let hex = normalize_color_token(raw_color).map_err(|msg| S2Error::Query {
                domain: path.canonical.clone(),
                message: msg,
                hint: "Pass 6-digit hex (`ffffff`), 3-digit hex (`fff`), or CSS color name (`slate`, `white`).".into(),
            })?;

            let prev = tty_state
                .lock()
                .map(|g| {
                    let fb = if is_bg {
                        &g.background_color
                    } else {
                        &g.foreground_color
                    };
                    desktop.read_color(is_bg, fb)
                })
                .unwrap_or_else(|_| {
                    if is_bg {
                        "#000000".into()
                    } else {
                        "#ffffff".into()
                    }
                });

            let started = Instant::now();
            let native_action = desktop.set_color(is_bg, &hex, dry_run)?;
            if !dry_run && let Ok(mut g) = tty_state.lock() {
                if is_bg {
                    g.background_color = hex.clone();
                } else {
                    g.foreground_color = hex.clone();
                }
            }

            Ok(NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: if dry_run {
                    0
                } else {
                    started.elapsed().as_millis() as u64
                },
                previous: Some(json!(prev)),
                current: Some(json!(hex)),
                message: format!(
                    "{} {} {role} color -> `{hex}`",
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    },
                    if probe.appearance.is_desktop() {
                        "desktop"
                    } else {
                        "TTY"
                    }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            })
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not writable on this host"),
        )),
    }
}
