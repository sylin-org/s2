use crate::capabilities::capability_unavailable;
use crate::console::{TtyAppearanceState, emit_osc_color};
use crate::probe::FreeBsdNamespaceProbe;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespacePath, NamespaceReadReport, NamespaceReceipt,
    NamespaceSensitivity, NamespaceValue, normalize_color_token,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Mutex;

pub(crate) fn get_appearance_namespace(
    probe: &FreeBsdNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    let state = tty_state
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|p| p.into_inner().clone());
    let backend = "freebsd/tty-ansi".to_owned();

    match path.canonical.as_str() {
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
                "FreeBSD TTY ANSI appearance exposes console colors only (no desktop theme/wallpaper session)",
            ))
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not available in FreeBSD TTY ANSI mode"),
        )),
    }
}

pub(crate) fn set_appearance_namespace(
    probe: &FreeBsdNamespaceProbe,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let backend = "freebsd/tty-ansi".to_owned();
    let outcome = if dry_run {
        "planned_dry_run"
    } else {
        "applied"
    };

    match path.canonical.as_str() {
        "system.appearance.background.color" | "system.appearance.foreground.color" => {
            let is_bg = path.canonical == "system.appearance.background.color";
            let raw = args.first().ok_or_else(|| S2Error::Parse {
                message: format!("missing color token for `{}`", path.canonical),
                hint: "Example: `s2 set appearance.background.color #101820`".into(),
            })?;
            let normalized = normalize_color_token(raw).map_err(|msg| S2Error::Query {
                domain: path.canonical.clone(),
                message: msg,
                hint: "Use 6-digit hex (`#rrggbb`), 3-digit hex (`#rgb`), or named color.".into(),
            })?;
            let osc_code: u8 = if is_bg { 11 } else { 10 };
            let native_action = format!("OSC {osc_code} ({normalized})");

            let prev = {
                let mut guard = match tty_state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                let old = if is_bg {
                    guard.background_color.clone()
                } else {
                    guard.foreground_color.clone()
                };
                if !dry_run {
                    if is_bg {
                        guard.background_color = normalized.clone();
                    } else {
                        guard.foreground_color = normalized.clone();
                    }
                }
                old
            };

            if !dry_run {
                emit_osc_color(osc_code, &normalized);
            }

            Ok(NamespaceReceipt {
                namespace: path.canonical.clone(),
                verb: "set".into(),
                dry_run,
                outcome: outcome.into(),
                backend,
                elevation_required: false,
                elapsed_ms: 0,
                previous: Some(json!(prev)),
                current: Some(json!(normalized)),
                message: format!(
                    "{} TTY {} color -> `{normalized}`",
                    if dry_run {
                        "Dry-run plan: would set"
                    } else {
                        "Set"
                    },
                    if is_bg { "background" } else { "foreground" }
                ),
                native_action: Some(native_action),
                inspect_cmd: Some(format!("s2 get {}", path.canonical)),
            })
        }
        "system.appearance.theme" | "system.appearance.background.image" => {
            Err(capability_unavailable(
                probe,
                host,
                &path.canonical,
                "FreeBSD TTY ANSI appearance exposes console colors only (no desktop theme/wallpaper session)",
            ))
        }
        other => Err(capability_unavailable(
            probe,
            host,
            other,
            format!("appearance capability `{other}` is not writable in FreeBSD TTY ANSI mode"),
        )),
    }
}
