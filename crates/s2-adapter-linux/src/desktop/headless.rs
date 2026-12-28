//! Headless / TTY Linux sub-adapter:
//! - Empty monitor list, `Ok(None)` capture (honest headless degradation)
//! - TTY ANSI OSC 10/11 foreground/background console color palette writes

use super::{LinuxDesktopAdapter, emit_tty_osc_color};
use crate::probe::{AppearanceBackend, LinuxNamespaceProbe};
use s2_engine::S2Error;
use s2_spec::DisplayMonitorRecord;

/// Headless / TTY Linux sub-adapter (no graphical compositor; OSC 10/11 palette only).
pub struct HeadlessDesktop;

impl LinuxDesktopAdapter for HeadlessDesktop {
    fn id(&self) -> &'static str {
        "headless"
    }

    fn appearance_backend(&self) -> AppearanceBackend {
        AppearanceBackend::TtyAnsi
    }

    fn list_monitors(&self, _probe: &LinuxNamespaceProbe) -> Vec<DisplayMonitorRecord> {
        Vec::new()
    }

    fn capture_rgb(
        &self,
        _host: &str,
        _probe: &LinuxNamespaceProbe,
        _monitors: &[DisplayMonitorRecord],
        _target: Option<&DisplayMonitorRecord>,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, S2Error> {
        Ok(None)
    }

    fn read_theme(&self, fallback: &str) -> String {
        fallback.to_owned()
    }

    fn read_wallpaper(&self, fallback_path: &str, fallback_fit: &str) -> (String, String) {
        (fallback_path.to_owned(), fallback_fit.to_owned())
    }

    fn read_color(&self, _is_bg: bool, fallback: &str) -> String {
        fallback.to_owned()
    }

    fn set_theme(&self, _theme: &str, _dry_run: bool) -> Result<String, S2Error> {
        Err(S2Error::Adapter(
            "headless TTY session has no graphical desktop compositor (no DISPLAY/WAYLAND_DISPLAY)"
                .into(),
        ))
    }

    fn set_wallpaper(
        &self,
        _img_path: &str,
        _fit: &str,
        _dry_run: bool,
    ) -> Result<String, S2Error> {
        Err(S2Error::Adapter(
            "headless TTY session has no graphical desktop compositor (no DISPLAY/WAYLAND_DISPLAY)"
                .into(),
        ))
    }

    fn set_color(&self, is_bg: bool, hex: &str, dry_run: bool) -> Result<String, S2Error> {
        let role = if is_bg { "background" } else { "foreground" };
        let osc_code: u8 = if is_bg { 11 } else { 10 };
        let native_action = format!("OSC {osc_code} ; {hex} (tty {role} palette)");
        if !dry_run {
            emit_tty_osc_color(osc_code, hex);
        }
        Ok(native_action)
    }
}

// ============================================================================
// UNIT TESTS (PURE RUST — RUNS ON BOTH WINDOWS & LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::build_capabilities;
    use crate::desktop::display_backend_for_probe;
    use crate::probe::ProbeSignals;
    use crate::{InitSystem, LinuxAdapter};
    use s2_engine::{DesktopAdapter, MediaAdapter};
    use s2_spec::DisplayCaptureOptions;

    #[test]
    fn headless_degradation_omits_display_capabilities_and_returns_clean_errors() {
        // 1. Headless probe (neither WAYLAND_DISPLAY nor DISPLAY set)
        let headless_probe = LinuxNamespaceProbe::headless_stone();
        assert_eq!(display_backend_for_probe(&headless_probe), None);

        let headless_caps = build_capabilities(&headless_probe);
        assert!(
            !headless_caps
                .iter()
                .any(|d| d.namespace.starts_with("system.display")),
            "headless Linux hosts must never advertise system.display.* capabilities"
        );

        let headless = LinuxAdapter::with_namespace_probe(InitSystem::Systemd, headless_probe);

        // Monitor enumeration returns empty Vec on headless host
        let monitors = headless.namespace_display_monitors().unwrap();
        assert!(monitors.is_empty());

        // Screenshot capture returns CapabilityUnavailable with clear headless reason
        let err = headless
            .capture_display_screenshot(None, DisplayCaptureOptions::default())
            .unwrap_err();
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                reason,
                siblings,
                ..
            } => {
                assert_eq!(namespace, "system.display.capture");
                assert!(
                    reason.contains("headless") && reason.contains("WAYLAND_DISPLAY"),
                    "unexpected headless reason: {reason}"
                );
                assert!(siblings.iter().any(|s| s == "system.clock"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // Per-monitor capture also returns CapabilityUnavailable with keyed namespace
        let keyed_err = headless
            .capture_display_screenshot(Some("mon-1"), DisplayCaptureOptions::preview())
            .unwrap_err();
        match keyed_err {
            S2Error::CapabilityUnavailable { namespace, .. } => {
                assert_eq!(namespace, "system.display/mon-1.capture");
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        // Direct HeadlessDesktop trait behavior
        let desktop = HeadlessDesktop;
        let probe = LinuxNamespaceProbe::headless_stone();
        assert!(desktop.list_monitors(&probe).is_empty());
        assert_eq!(
            desktop.capture_rgb("stone", &probe, &[], None).unwrap(),
            None
        );
        assert_eq!(
            desktop.set_color(true, "#708090", true).unwrap(),
            "OSC 11 ; #708090 (tty background palette)"
        );
        assert_eq!(
            desktop.set_color(false, "#ffffff", true).unwrap(),
            "OSC 10 ; #ffffff (tty foreground palette)"
        );

        // 2. Wayland session advertises backend "linux/wayland"
        let wayland_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            wayland_display: Some("wayland-0".into()),
            x11_display: Some(":0".into()),
            ..ProbeSignals::default()
        });
        assert_eq!(
            display_backend_for_probe(&wayland_probe),
            Some("linux/wayland")
        );
        let wayland_caps = build_capabilities(&wayland_probe);
        let wayland_disp: Vec<_> = wayland_caps
            .iter()
            .filter(|d| d.namespace.starts_with("system.display"))
            .collect();
        assert_eq!(wayland_disp.len(), 4);
        assert!(wayland_disp.iter().all(|d| d.backend == "linux/wayland"));

        // 3. Pure X11 session advertises backend "linux/x11"
        let x11_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
            x11_display: Some(":0".into()),
            ..ProbeSignals::default()
        });
        assert_eq!(display_backend_for_probe(&x11_probe), Some("linux/x11"));
        let x11_caps = build_capabilities(&x11_probe);
        let x11_disp: Vec<_> = x11_caps
            .iter()
            .filter(|d| d.namespace.starts_with("system.display"))
            .collect();
        assert_eq!(x11_disp.len(), 4);
        assert!(x11_disp.iter().all(|d| d.backend == "linux/x11"));
    }
}
