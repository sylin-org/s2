use crate::appearance::{TtyAppearanceState, get_appearance_namespace, set_appearance_namespace};
use crate::audio::{
    get_audio_device_item, get_audio_namespace, set_audio_device_item, set_audio_namespace,
};
use crate::capabilities::{build_capabilities, capability_unavailable};
use crate::clipboard::{get_clipboard_namespace, run_clipboard_clear, set_clipboard_namespace};
use crate::clock::{get_clock_namespace, run_clock_sync, set_clock_namespace};
use crate::console::query::get_console_namespace_from;
use crate::display::get_virtual_display_namespace_from;
use crate::hostname::{get_system_name, set_system_name};
use crate::identity::InitSystem;
use crate::probe::{CachedProbe, resolve_probe};
use s2_engine::S2Error;
use s2_spec::{NamespacePath, NamespaceReadReport, NamespaceReceipt};

use std::sync::Mutex;

pub fn namespace_get(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    init: InitSystem,
    host: &str,
    path: &NamespacePath,
    mime_hint: Option<&str>,
) -> Result<NamespaceReadReport, S2Error> {
    if path.canonical == "system.host.name" {
        return Ok(get_system_name(init));
    }

    let probe = resolve_probe(cache);

    // Keyed audio device items: `system.audio.inventory[.playback|.recording]/<id>[.<member>]`
    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.inventory"
                | "system.audio.playback"
                | "system.audio.recording"
        )
    {
        return get_audio_device_item(&probe, host, path, col, item_key);
    }

    if path.canonical == "system.audio" || path.canonical.starts_with("system.audio.") {
        return get_audio_namespace(&probe, host, path);
    }
    if path.canonical == "system.appearance" || path.canonical.starts_with("system.appearance.") {
        return get_appearance_namespace(&probe, tty_state, host, path);
    }
    if path.canonical == "system.clock" || path.canonical.starts_with("system.clock.") {
        return get_clock_namespace(&probe, host, path);
    }
    if path.canonical == "system.clipboard" || path.canonical.starts_with("system.clipboard.") {
        return get_clipboard_namespace(&probe, host, path, mime_hint);
    }
    if path.canonical == "system.display.virtual" {
        let vd_probe = crate::desktop::probe_live_virtual_display_runtimes();
        return Ok(get_virtual_display_namespace_from(
            &vd_probe,
            std::path::Path::new("/sys"),
        ));
    }
    if path.canonical == "system.console.screen"
        || path.canonical.starts_with("system.console.")
        || matches!(
            path.collection.as_deref(),
            Some("system.console")
        )
    {
        return get_console_namespace_from(
            &probe,
            host,
            path,
            mime_hint,
            std::path::Path::new("/dev"),
            std::path::Path::new("/sys"),
        );
    }

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!(
            "capability `{}` is not available on this Linux host",
            path.canonical
        ),
    ))
}

// Keep the adapter state and per-request mutation controls explicit.
#[allow(clippy::too_many_arguments)]
pub fn namespace_set(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    init: InitSystem,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    blob: Option<(&str, &[u8])>,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if path.canonical == "system.host.name" {
        return set_system_name(init, host, args, dry_run);
    }

    let probe = resolve_probe(cache);

    if let (Some(col), Some(item_key)) = (&path.collection, &path.item_key)
        && matches!(
            col.as_str(),
            "system.audio.inventory"
                | "system.audio.playback"
                | "system.audio.recording"
        )
    {
        return set_audio_device_item(&probe, host, path, col, item_key, args, dry_run);
    }

    if path.canonical == "system.audio" || path.canonical.starts_with("system.audio.") {
        return set_audio_namespace(&probe, host, path, args, dry_run);
    }
    if path.canonical == "system.appearance" || path.canonical.starts_with("system.appearance.") {
        return set_appearance_namespace(&probe, tty_state, host, path, args, dry_run);
    }
    if path.canonical == "system.clock" || path.canonical.starts_with("system.clock.") {
        return set_clock_namespace(&probe, host, path, args, dry_run);
    }
    if path.canonical == "system.clipboard" || path.canonical.starts_with("system.clipboard.") {
        return set_clipboard_namespace(&probe, host, path, args, blob, dry_run);
    }
    if path.canonical == "system.display.virtual" {
        return Err(S2Error::Query {
            domain: path.canonical.clone(),
            message: "capability `system.display.virtual` is read-only (`access=ro`)".into(),
            hint: "Read it with `s2 get display.virtual`.".into(),
        });
    }

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!(
            "capability `{}` is not writable on this Linux host",
            path.canonical
        ),
    ))
}

pub fn namespace_run(
    cache: &Mutex<Option<CachedProbe>>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let probe = resolve_probe(cache);
    match path.canonical.as_str() {
        "system.clock.sync" => run_clock_sync(&probe, args, dry_run),
        "system.clipboard.clear" => run_clipboard_clear(&probe, host, dry_run),
        other => {
            if build_capabilities(&probe)
                .iter()
                .any(|d| d.namespace.eq_ignore_ascii_case(other))
            {
                Err(S2Error::Query {
                    domain: other.to_owned(),
                    message: format!(
                        "capability `{other}` is not an executable action (`access=exec`)"
                    ),
                    hint: format!("Inspect it with `s2 describe {other}`."),
                })
            } else {
                Err(capability_unavailable(
                    &probe,
                    host,
                    other,
                    format!("action `{other}` is not available on this Linux host"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests;
