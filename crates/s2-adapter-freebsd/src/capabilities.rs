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
            // OSS mixer does not provide real-time PCM spectrum capture yet; omit spectrum stream honestly.
            if desc.namespace == "system.audio.playback.spectrum" {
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
    build_capabilities(&probe)
}
