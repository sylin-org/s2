use crate::hostname::{detect_is_nixos, hostname_backend_for};
use crate::identity::InitSystem;
use crate::probe::{
    AppearanceBackend, AudioBackend, CachedProbe, ClipboardBackend, LinuxNamespaceProbe,
    resolve_probe,
};
use s2_engine::S2Error;
use s2_spec::{
    NamespaceDescriptor, NamespacePath, display_namespace_descriptors, system_events_descriptor,
    system_name_descriptor, wave1_namespace_descriptors,
};
use std::collections::BTreeSet;
use std::sync::Mutex;

/// Builds the honest capability catalog matching only what is genuinely available on this host.
pub fn build_capabilities(probe: &LinuxNamespaceProbe) -> Vec<NamespaceDescriptor> {
    let all = wave1_namespace_descriptors(
        probe.audio.label(),
        probe.appearance.label(),
        probe.clock.label(),
        probe.clipboard.label(),
    );

    let mut out = Vec::with_capacity(all.len());
    for mut desc in all {
        if desc.namespace.starts_with("system.audio") {
            if probe.audio == AudioBackend::None {
                continue;
            }
            out.push(desc);
        } else if desc.namespace.starts_with("system.appearance") {
            if probe.appearance == AppearanceBackend::TtyAnsi {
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
                    // Headless / TTY Linux MUST NOT advertise theme or background.image.
                    _ => continue,
                }
            } else {
                out.push(desc);
            }
        } else if desc.namespace.starts_with("system.clock") {
            // ALWAYS advertised on every Linux host.
            out.push(desc);
        } else if desc.namespace.starts_with("system.clipboard") {
            if probe.clipboard == ClipboardBackend::None {
                continue;
            }
            out.push(desc);
        }
    }
    if let Some(display_backend) = crate::desktop::display_backend_for_probe(probe) {
        out.extend(display_namespace_descriptors(display_backend));
    }
    let events_backend = if probe.audio == AudioBackend::PulsePactl {
        "linux/pactl+diff"
    } else {
        "linux/diff"
    };
    out.push(system_events_descriptor(events_backend));
    out
}

pub(crate) fn capability_unavailable(
    probe: &LinuxNamespaceProbe,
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

pub fn namespace_capabilities(
    cache: &Mutex<Option<CachedProbe>>,
    init: InitSystem,
) -> Vec<NamespaceDescriptor> {
    let probe = resolve_probe(cache);
    let mut caps = build_capabilities(&probe);
    caps.push(system_name_descriptor(hostname_backend_for(
        init,
        detect_is_nixos(),
    )));
    let console_probe = crate::console::probe_console_availability(
        std::path::Path::new("/dev"),
        std::path::Path::new("/sys"),
    );
    if console_probe.present {
        caps.extend(s2_spec::console_descriptors(
            crate::console::CONSOLE_BACKEND,
            console_probe.readable,
            Some(crate::console::CONSOLE_SETUP_ITEM_ID),
            console_probe.reason.as_deref(),
        ));
    }
    let vd_probe = crate::desktop::probe_live_virtual_display_runtimes();
    caps.push(s2_spec::virtual_display_descriptor(
        &vd_probe.backend,
        true,
        vd_probe.available,
        Some(crate::desktop::VIRTUAL_DISPLAY_SETUP_ITEM_ID),
        vd_probe.reason.as_deref(),
    ));
    caps.extend(s2_spec::power_namespace_descriptors(
        crate::power::power_backend_for(init),
        crate::power::host_supports_suspend(),
    ));
    caps.extend(s2_spec::session_namespace_descriptors(
        crate::session::session_backend_for(init),
        probe.graphical && crate::session::has_logind(init),
    ));
    let (_, restart_supported) = crate::substrate::detect_substrate_supervisor(init);
    caps.extend(s2_spec::substrate_namespace_descriptors(
        crate::substrate::substrate_backend_for(init),
        restart_supported,
    ));
    let pkg_sig = crate::packages::probe_package_signals();
    let pkg_managers = crate::packages::detect_package_managers_from_signals(&pkg_sig);
    let pkg_backend = crate::packages::packages_backend_for(&pkg_managers);
    let (supports_upgrade, supports_install_remove) =
        crate::packages::primary_mutation_support(&pkg_managers);
    caps.extend(s2_spec::packages_namespace_descriptors(
        &pkg_backend,
        supports_upgrade,
        supports_install_remove,
        (pkg_sig.has_python_apt && pkg_managers.iter().any(|p| p.name == "apt"))
            .then_some("linux/apt"),
    ));
    let update_backend = crate::packages::update_backend_for(&pkg_managers, pkg_sig.has_fwupdmgr);
    let supports_run = crate::packages::supports_update_run(&pkg_managers);
    caps.extend(s2_spec::update_namespace_descriptors(
        &update_backend,
        supports_run,
    ));
    caps
}
