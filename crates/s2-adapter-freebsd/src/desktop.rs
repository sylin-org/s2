mod adapter;
use crate::appearance::{get_appearance_namespace, set_appearance_namespace};
use crate::audio::{get_audio_namespace, set_audio_namespace};
use crate::capabilities::{build_capabilities, capability_unavailable};
use crate::clock::{get_clock_namespace, run_clock_sync, set_clock_namespace};
use crate::console::TtyAppearanceState;
use crate::hostname::{get_system_name, set_system_name};
use crate::probe::{CachedProbe, resolve_probe};
use s2_engine::S2Error;
use s2_spec::{NamespacePath, NamespaceReadReport, NamespaceReceipt};
use std::sync::Mutex;

pub fn namespace_get(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
) -> Result<NamespaceReadReport, S2Error> {
    if matches!(path.canonical.as_str(), "system.host.name") {
        return get_system_name();
    }

    let probe = resolve_probe(cache);
    if crate::clipboard::owns(&path.canonical) {
        return Err(crate::clipboard::unavailable(&probe, host, &path.canonical));
    }

    if let Some(ref col) = path.collection
        && matches!(
            col.as_str(),
            "system.audio.inventory"
                | "system.audio.playback"
                | "system.audio.recording"
        )
    {
        return get_audio_namespace(&probe, host, path);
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

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!(
            "capability `{}` is not available on this FreeBSD host",
            path.canonical
        ),
    ))
}

pub fn namespace_set(
    cache: &Mutex<Option<CachedProbe>>,
    tty_state: &Mutex<TtyAppearanceState>,
    host: &str,
    path: &NamespacePath,
    args: &[String],
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if matches!(path.canonical.as_str(), "system.host.name") {
        return set_system_name(host, args, dry_run);
    }

    let probe = resolve_probe(cache);
    if crate::clipboard::owns(&path.canonical) {
        return Err(crate::clipboard::unavailable(&probe, host, &path.canonical));
    }

    if let Some(ref col) = path.collection
        && matches!(
            col.as_str(),
            "system.audio.inventory"
                | "system.audio.playback"
                | "system.audio.recording"
        )
    {
        return set_audio_namespace(&probe, host, path, args, dry_run);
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

    Err(capability_unavailable(
        &probe,
        host,
        &path.canonical,
        format!(
            "capability `{}` is not writable on this FreeBSD host",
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
    if crate::clipboard::owns(&path.canonical) {
        return Err(crate::clipboard::unavailable(&probe, host, &path.canonical));
    }
    match path.canonical.as_str() {
        "system.clock.sync" => run_clock_sync(args, dry_run),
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
                    format!("action `{other}` is not available on this FreeBSD host"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests;
