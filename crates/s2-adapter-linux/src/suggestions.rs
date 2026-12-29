//! Read-only, host-local observations. Never refresh a repository or open a capture stream.
mod hardware;

use crate::{desktop, packages};
use s2_spec::{PackageManagerInfo, PackageSuggestion};

#[derive(Default)]
struct Signals {
    wlroots: bool,
    output: bool,
    wayland: bool,
    desktop_session: bool,
    has_randr: bool,
    has_grim: bool,
    has_jpeg: bool,
    has_ffmpeg: bool,
    has_clipboard: bool,
}

fn recommend(manager: &PackageManagerInfo, p: &Signals) -> Vec<PackageSuggestion> {
    let backend = manager.name.as_str();
    if !matches!(
        backend,
        "apt" | "pacman" | "apk" | "xbps" | "rpm-ostree" | "nix" | "guix"
    ) {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let mut add =
        |id: &str, name: &str, helper: &str, capability: &str, benefit: &str, reason: &str| {
            rows.push(PackageSuggestion {
                id: id.into(),
                name: name.into(),
                manager: manager.name.clone(),
                category: "media".into(),
                capability: capability.into(),
                benefit: benefit.into(),
                helper: helper.into(),
                reason: reason.into(),
                installable: manager.supports_install_remove,
            });
        };

    if p.wlroots && !p.has_randr {
        add(
            "display-outputs",
            "wlr-randr",
            "wlr-randr",
            "system.display.inventory",
            "enable",
            "A wlroots session is active. Enumerate its outputs with wlr-randr.",
        );
    }
    if p.wlroots && !p.has_grim {
        add(
            "wayland-capture",
            "grim",
            "grim",
            "system.display.capture",
            "enable",
            "A wlroots session is active. Add native Wayland screenshot capture.",
        );
    }
    if p.output && (!p.wlroots || p.has_grim) && !p.has_jpeg {
        let package = match backend {
            "apt" => Some("libjpeg-turbo-progs"),
            "pacman" => Some("libjpeg-turbo"),
            "apk" => Some("libjpeg-turbo-utils"),
            "rpm-ostree" => Some("libjpeg-turbo-utils"),
            "nix" => Some("libjpeg_turbo"),
            _ => None,
        };
        if let Some(name) = package {
            add(
                "preview-jpeg",
                name,
                "cjpeg",
                "system.display.capture",
                "accelerate",
                "An output is present. Use a fast JPEG encoder for lower-bandwidth lossy previews.",
            );
        }
    }
    if p.desktop_session && p.wayland && !p.has_clipboard {
        add(
            "wayland-clipboard",
            "wl-clipboard",
            "wl-copy, wl-paste",
            "system.clipboard",
            "enable",
            "The Wayland session lacks clipboard helpers. Existing clipboard policy still applies.",
        );
    }
    if !p.has_ffmpeg {
        let package = if backend == "rpm-ostree" {
            "ffmpeg-free"
        } else {
            "ffmpeg"
        };
        let capability = "system.media.pipeline";
        add(
            "media-codecs",
            package,
            "ffmpeg",
            capability,
            "extend",
            "Enable file transcoding and encoding with the local FFmpeg build. Capture still needs a device and session.",
        );
    }
    rows
}

pub(crate) fn collect() -> Vec<PackageSuggestion> {
    let managers = packages::detect_package_managers();
    let Some(manager) = managers.first() else {
        return Vec::new();
    };
    let mut rows = media(manager);
    rows.extend(hardware::collect(manager));
    rows
}

fn media(manager: &PackageManagerInfo) -> Vec<PackageSuggestion> {
    let probe = crate::probe::probe_host_namespaces();
    let has = crate::command::command_in_path;
    let mut p = Signals {
        has_ffmpeg: has("ffmpeg"),
        has_jpeg: has("cjpeg"),
        ..Signals::default()
    };
    // A configured desktop belongs to another UID. Do not infer access to
    // the user's clipboard, audio or another display from the system service.
    #[cfg(target_os = "linux")]
    if let Some(seat) = desktop::wlroots_seat::configured() {
        if let Ok(seat) = seat {
            p.wlroots = true;
            p.has_randr = std::path::Path::new("/usr/bin/wlr-randr").is_file();
            p.has_grim = std::path::Path::new("/usr/bin/grim").is_file();
            p.output = p.has_randr && seat.monitors().is_ok_and(|m| !m.is_empty());
        }
        return recommend(manager, &p);
    }
    if probe.graphical {
        let desktop = desktop::resolve_desktop(&probe);
        p.desktop_session = true;
        p.wayland = probe.wayland;
        p.wlroots = probe.wayland && matches!(desktop.id(), "hyprland" | "wlroots");
        p.has_randr = desktop.id() == "hyprland" || has("wlr-randr");
        p.has_grim = has("grim");
        p.output = !desktop.list_monitors(&probe).is_empty();
        p.has_clipboard = has("wl-copy") && has("wl-paste");
    }
    recommend(manager, &p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guix_media_suggestions_are_advisory_only() {
        let managers =
            packages::detect_package_managers_from_signals(&packages::PackageProbeSignals {
                is_guix_system: true,
                ..Default::default()
            });
        let rows = recommend(&managers[0], &Signals::default());
        assert_eq!(rows[0].id, "media-codecs");
        assert!(!rows[0].installable);
    }

    #[test]
    fn optional_helpers_follow_session_device_and_manager_evidence() {
        let mut mgr =
            packages::detect_package_managers_from_signals(&packages::PackageProbeSignals {
                has_apt: true,
                ..Default::default()
            })
            .remove(0);
        let mut p = Signals::default();
        assert_eq!(recommend(&mgr, &p)[0].id, "media-codecs");
        p.wlroots = true;
        let rows = recommend(&mgr, &p);
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["wlr-randr", "grim", "ffmpeg"]
        );
        p.has_randr = true;
        p.has_grim = true;
        p.output = true;
        let rows = recommend(&mgr, &p);
        assert_eq!(rows[0].name, "libjpeg-turbo-progs");
        assert_eq!(rows[1].name, "ffmpeg");
        assert!(rows.iter().all(|s| s.installable));
        mgr.name = "pacman".into();
        assert_eq!(recommend(&mgr, &p)[0].name, "libjpeg-turbo");
        mgr.name = "nix".into();
        mgr.supports_install_remove = false;
        assert!(recommend(&mgr, &p).iter().all(|s| !s.installable));
        p.has_jpeg = true;
        p.has_ffmpeg = true;
        assert!(recommend(&mgr, &p).is_empty());
        p.desktop_session = true;
        p.wayland = true;
        assert_eq!(recommend(&mgr, &p)[0].name, "wl-clipboard");
        mgr.name = "flatpak".into();
        assert!(recommend(&mgr, &p).is_empty());
    }
}
