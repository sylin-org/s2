use crate::probe::{AudioBackend, CachedProbe, FreeBsdNamespaceProbe, resolve_probe};
use s2_engine::S2Error;
use s2_spec::{
    NamespaceDescriptor, NamespacePath, system_events_descriptor, system_name_descriptor,
    wave1_namespace_descriptors,
};
use std::collections::BTreeSet;
use std::sync::Mutex;

/// Builds the honest FreeBSD capability catalog:
/// - `system.audio.*` only when `/dev/sndstat` exposes `pcm*` devices (`freebsd/oss-mixer`)
/// - `system.clock.*` always (`freebsd/posix-clock`)
/// - `system.appearance`, `.background.color`, `.foreground.color` (`freebsd/tty-ansi`; no desktop wallpaper/theme)
/// - `system.events` (`freebsd/diff`)
pub fn build_capabilities(probe: &FreeBsdNamespaceProbe) -> Vec<NamespaceDescriptor> {
    let all = wave1_namespace_descriptors(
        probe.audio.label(),
        "freebsd/tty-ansi",
        "freebsd/posix-clock",
        crate::clipboard::BACKEND,
    );

    let mut out = Vec::with_capacity(all.len());
    for mut desc in all {
        if desc.namespace.starts_with("system.audio") {
            if probe.audio == AudioBackend::None {
                continue;
            }
            // The live catalog declares stream boundaries separately from the mixer.
            if matches!(
                desc.namespace.as_str(),
                "system.audio.playback.spectrum" | "system.audio.playback.samples"
            ) {
                continue;
            }
            out.push(desc);
        } else if desc.namespace.starts_with("system.appearance") {
            match desc.namespace.as_str() {
                "system.appearance" => {
                    desc.summary =
                        "TTY ANSI console background and foreground color palette.".into();
                    out.push(desc);
                }
                "system.appearance.background.color" => {
                    desc.summary =
                        "TTY ANSI console background color (OSC 11, normalized to `#rrggbb`)."
                            .into();
                    out.push(desc);
                }
                "system.appearance.foreground.color" => {
                    desc.summary =
                        "TTY ANSI console foreground color (OSC 10, normalized to `#rrggbb`)."
                            .into();
                    out.push(desc);
                }
                _ => continue,
            }
        } else if desc.namespace.starts_with("system.clock") {
            out.push(desc);
        } else if crate::clipboard::owns(&desc.namespace) {
            continue;
        }
    }

    out.push(system_name_descriptor("freebsd/hostname+sysrc"));
    out.push(system_events_descriptor("freebsd/diff"));
    out
}

pub(crate) fn capability_unavailable(
    probe: &FreeBsdNamespaceProbe,
    host: &str,
    namespace: &str,
    reason: impl Into<String>,
) -> S2Error {
    let caps = build_capabilities(probe);
    let parent_prefix = NamespacePath::parse(namespace)
        .map(|p| p.parent_prefix())
        .unwrap_or_else(|_| match namespace.rsplit_once('.') {
            Some((p, _)) => p.to_owned(),
            None => namespace.to_owned(),
        });
    let prefix_dot = format!("{parent_prefix}.");

    let mut found: BTreeSet<String> = caps
        .iter()
        .filter(|d| {
            !d.namespace.eq_ignore_ascii_case(namespace)
                && (d.namespace.eq_ignore_ascii_case(&parent_prefix)
                    || d.namespace
                        .to_ascii_lowercase()
                        .starts_with(&prefix_dot.to_ascii_lowercase()))
        })
        .map(|d| d.namespace.clone())
        .collect();

    if found.is_empty() {
        for d in &caps {
            if let Ok(parsed) = NamespacePath::parse(&d.namespace)
                && let Some(root) = parsed.top_level_namespace()
            {
                found.insert(root);
            }
        }
    }

    S2Error::CapabilityUnavailable {
        namespace: namespace.to_owned(),
        host: host.to_owned(),
        reason: reason.into(),
        siblings: found.into_iter().collect(),
    }
}

pub fn namespace_capabilities(cache: &Mutex<Option<CachedProbe>>) -> Vec<NamespaceDescriptor> {
    let probe = resolve_probe(cache);
    let mut out = build_capabilities(&probe);
    if cache
        .lock()
        .is_ok_and(|c| c.as_ref().is_some_and(|c| c.pinned))
    {
        return out;
    }
    let input = std::fs::read_to_string("/dev/sndstat")
        .ok()
        .map(|text| crate::audio::parse_sndstat(&text).iter().any(|d| d.has_rec));
    // The catalog otherwise derives these streams from mixer inventory.
    // A playback mixer is not a monitor and says nothing about microphone inputs.
    for path in [
        "system.audio.recording.samples",
        "system.audio.recording.spectrum",
        "system.audio.playback.samples",
        "system.audio.playback.spectrum",
    ] {
        let mut d = s2_spec::context::meta::resource_descriptor(path, "freebsd/oss-mixer");
        if path.starts_with("system.audio.playback.") {
            d.availability.implemented = false;
            d.availability.unavailable_reason = Some(
                "The OSS mixer has no playback monitor. Select a recording input instead.".into(),
            );
        } else {
            d.availability.hardware_present = input;
            if input == Some(false) {
                d.availability.unavailable_reason = Some(
                    "OSS reports no recording input. Check /dev/sndstat for a recording endpoint."
                        .into(),
                );
            } else if input.is_none() || s2_media::ffmpeg::process::executable("ffmpeg").is_none() {
                d.availability.implemented = false;
                d.availability.unavailable_reason = Some(if input.is_none() {
                    "Cannot verify OSS inputs. Check access to /dev/sndstat."
                } else { "Preview the required codec installation with s2 setup media --enable media-codecs." }.into());
            }
        }
        out.push(d);
    }
    let session = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var("DISPLAY").is_ok_and(|v| v.starts_with(':'));
    let unavailable = |d: &mut NamespaceDescriptor| {
        if !session {
            d.availability.session_available = Some(false);
            d.availability.unavailable_reason =
                Some("Run from the signed-in local graphical session.".into());
        } else {
            d.availability.implemented = false;
            d.availability.unavailable_reason =
                Some("Check the desktop provider in the signed-in session.".into());
        }
    };
    if crate::clipboard::provider().is_none() {
        for mut d in wave1_namespace_descriptors("none", "none", "none", crate::clipboard::BACKEND)
        {
            if crate::clipboard::owns(&d.namespace) && !d.namespace.ends_with(".clear") {
                d.access = s2_spec::NamespaceAccess::Ro;
                unavailable(&mut d);
                out.push(d);
            }
        }
    }
    if let Some(tool) = crate::clipboard::provider() {
        for mut d in wave1_namespace_descriptors("none", "none", "none", tool) {
            if crate::clipboard::owns(&d.namespace)
                && !d.namespace.ends_with(".clear")
                && !(tool == "xsel" && d.namespace.ends_with(".formats"))
            {
                d.access = s2_spec::NamespaceAccess::Ro;
                out.push(d)
            }
        }
    }
    if std::path::Path::new("/dev/ttyv0").exists() {
        out.extend(s2_spec::console_descriptors(
            "freebsd/vt",
            false,
            None,
            Some("vt(4) exposes terminal metadata only."),
        ));
    }
    if let Some(backend) = crate::display::backend() {
        out.extend(
            s2_spec::display_namespace_descriptors(backend)
                .into_iter()
                .filter(|d| {
                    backend != "freebsd/grim"
                        || matches!(
                            d.namespace.as_str(),
                            "system.display.capture" | "system.display.preview"
                        )
                }),
        );
    } else {
        for mut d in s2_spec::display_namespace_descriptors("freebsd/desktop") {
            if matches!(
                d.namespace.as_str(),
                "system.display.capture" | "system.display.preview" | "system.display.inventory"
            ) {
                unavailable(&mut d);
                out.push(d);
            }
        }
    }
    out
}
