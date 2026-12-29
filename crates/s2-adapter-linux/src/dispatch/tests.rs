use crate::LinuxAdapter;
use crate::audio::plan_audio_device_item_set;
use crate::capabilities::build_capabilities;
use crate::clipboard::{choose_preferred_mime, parse_wl_paste_mime_list, parse_xclip_targets};
use crate::console::query::get_console_namespace_from;
use crate::display::get_virtual_display_namespace_from;
use crate::identity::InitSystem;
use crate::probe::{
    AppearanceBackend, AudioBackend, ClipboardBackend, LinuxNamespaceProbe, ProbeSignals,
    infer_desktop_from_process_names,
};
use s2_engine::S2Error;
use s2_engine::{DesktopAdapter, MetaAdapter};
use s2_spec::{
    AudioDeviceRecord, AudioDirection, NamespaceAccess, NamespaceKind, NamespacePath,
    NamespaceValue,
};
use serde_json::json;
use std::fs;
use std::sync::Arc;

#[test]
fn clipboard_mime_parsers_and_kind_classifier() {
    let wl = "text/plain;charset=utf-8\ntext/html\nimage/png\ntext/uri-list\napplication/octet-stream\ntext/html\n";
    let wl_entries = parse_wl_paste_mime_list(wl);
    assert_eq!(wl_entries.len(), 5);
    assert_eq!(wl_entries[0].kind, "text");
    assert_eq!(wl_entries[1].kind, "text");
    assert_eq!(wl_entries[2].kind, "image");
    assert_eq!(wl_entries[3].kind, "files");
    assert_eq!(wl_entries[4].kind, "binary");

    let xclip = "TIMESTAMP\nTARGETS\nMULTIPLE\nUTF8_STRING\nSTRING\nimage/png\nx-special/gnome-copied-files\n";
    let x_entries = parse_xclip_targets(xclip);
    assert_eq!(x_entries.len(), 3);
    assert_eq!(x_entries[0].mime, "text/plain;charset=utf-8");
    assert_eq!(x_entries[0].kind, "text");
    assert_eq!(x_entries[1].mime, "image/png");
    assert_eq!(x_entries[1].kind, "image");
    assert_eq!(x_entries[2].mime, "x-special/gnome-copied-files");
    assert_eq!(x_entries[2].kind, "files");

    assert_eq!(
        choose_preferred_mime(&wl_entries, None),
        "text/plain;charset=utf-8"
    );
    assert_eq!(
        choose_preferred_mime(&wl_entries, Some("text/plain")),
        "text/plain;charset=utf-8"
    );
    assert_eq!(
        choose_preferred_mime(&wl_entries, Some("image/png")),
        "image/png"
    );
}

#[test]
fn honest_capability_lattice_headless_vs_desktop() {
    // 1. Headless host: NO GUI, NO audio, NO clipboard.
    let headless_probe = LinuxNamespaceProbe::headless_stone();
    assert!(!headless_probe.graphical);
    assert_eq!(headless_probe.audio, AudioBackend::None);
    assert_eq!(headless_probe.appearance, AppearanceBackend::TtyAnsi);
    assert_eq!(headless_probe.clipboard, ClipboardBackend::None);

    let headless_caps = build_capabilities(&headless_probe);
    let headless_names: Vec<&str> = headless_caps.iter().map(|d| d.namespace.as_str()).collect();

    // Must OMIT audio.*, clipboard.*, appearance.theme, appearance.background.image.
    assert!(!headless_names.iter().any(|n| n.starts_with("system.audio")));
    assert!(
        !headless_names
            .iter()
            .any(|n| n.starts_with("system.clipboard"))
    );
    assert!(!headless_names.contains(&"system.appearance.theme"));
    assert!(!headless_names.contains(&"system.appearance.background.image"));

    // Must RETAIN clock.* and TTY appearance color properties.
    assert!(headless_names.contains(&"system.clock"));
    assert!(headless_names.contains(&"system.clock.utc"));
    assert!(headless_names.contains(&"system.clock.local"));
    assert!(headless_names.contains(&"system.clock.timezone"));
    assert!(headless_names.contains(&"system.clock.ntp.synced"));
    assert!(headless_names.contains(&"system.clock.ntp.server"));
    assert!(headless_names.contains(&"system.clock.sync"));
    assert!(headless_names.contains(&"system.appearance"));
    assert!(headless_names.contains(&"system.appearance.background.color"));
    assert!(headless_names.contains(&"system.appearance.foreground.color"));
    let headless_events = headless_caps
        .iter()
        .find(|d| d.namespace == "system.events")
        .expect("headless host must advertise system.events");
    assert_eq!(headless_events.backend, "linux/diff");

    // Calling `set appearance.background.image` on headless Stone returns CapabilityUnavailable
    // with sibling hint `system.appearance.background.color`!
    let headless_adapter = LinuxAdapter::with_namespace_probe(InitSystem::Systemd, headless_probe);
    let img_path = NamespacePath::parse("appearance.background.image").unwrap();
    let err = headless_adapter
        .namespace_set(&img_path, &["foo.jpg".into()], None, true)
        .unwrap_err();
    match err {
        S2Error::CapabilityUnavailable {
            namespace,
            siblings,
            ..
        } => {
            assert_eq!(namespace, "system.appearance.background.image");
            assert!(
                siblings
                    .iter()
                    .any(|s| s == "system.appearance.background.color"),
                "expected sibling hint system.appearance.background.color, got {siblings:?}"
            );
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }

    // 2. Full Wayland Desktop (e.g. test-01 CachyOS with PipeWire + GNOME/KDE + wl-clipboard).
    let desktop_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
        wayland_display: Some("wayland-0".into()),
        xdg_current_desktop: Some("KDE".into()),
        has_pactl_devices: true,
        has_kde_config: true,
        has_timedatectl: true,
        has_wl_clipboard: true,
        ..ProbeSignals::default()
    });
    assert!(desktop_probe.graphical);
    assert_eq!(desktop_probe.audio, AudioBackend::PulsePactl);
    assert_eq!(desktop_probe.appearance, AppearanceBackend::KdePlasma);
    assert_eq!(desktop_probe.clipboard, ClipboardBackend::WaylandWlClip);

    let desktop_caps = build_capabilities(&desktop_probe);
    let desktop_names: Vec<&str> = desktop_caps.iter().map(|d| d.namespace.as_str()).collect();
    assert!(desktop_names.contains(&"system.audio.playback.volume"));
    assert!(desktop_names.contains(&"system.audio.playback.inventory"));
    assert!(desktop_names.contains(&"system.appearance.theme"));
    assert!(desktop_names.contains(&"system.appearance.background.image"));
    assert!(desktop_names.contains(&"system.appearance.background.color"));
    assert!(desktop_names.contains(&"system.clock.sync"));
    assert!(desktop_names.contains(&"system.clipboard"));
    assert!(desktop_names.contains(&"system.clipboard.formats"));
    assert!(desktop_names.contains(&"system.clipboard.clear"));
    let desktop_events = desktop_caps
        .iter()
        .find(|d| d.namespace == "system.events")
        .expect("desktop host must advertise system.events");
    assert_eq!(desktop_events.backend, "linux/pactl+diff");
}

#[test]
fn dry_run_receipts_cover_audio_appearance_clock_and_clipboard() {
    // Desktop adapter with pinned probe for deterministic cross-platform dry-run tests.
    let desktop_probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
        wayland_display: Some("wayland-0".into()),
        xdg_current_desktop: Some("GNOME".into()),
        has_pactl_devices: true,
        has_gsettings: true,
        has_timedatectl: true,
        has_wl_clipboard: true,
        ..ProbeSignals::default()
    });
    let adapter = LinuxAdapter::with_namespace_probe(InitSystem::Systemd, desktop_probe);

    // 1. Audio master volume (percentage syntax) & explicit mute + keyed item receipt
    let vol_r = adapter
        .namespace_set(
            &NamespacePath::parse("audio.playback.volume").unwrap(),
            &["50%".into()],
            None,
            true,
        )
        .unwrap();
    assert!(vol_r.dry_run);
    assert_eq!(vol_r.outcome, "planned_dry_run");
    assert_eq!(vol_r.current, Some(json!(0.5)));
    assert!(
        vol_r
            .native_action
            .as_deref()
            .unwrap()
            .contains("pactl set-sink-volume @DEFAULT_SINK@ 50%")
    );

    let mute_r = adapter
        .namespace_set(
            &NamespacePath::parse("audio.playback.muted").unwrap(),
            &["true".into()],
            None,
            true,
        )
        .unwrap();
    assert_eq!(mute_r.outcome, "planned_dry_run");
    assert_eq!(mute_r.current, Some(json!(true)));

    let sample_dev = AudioDeviceRecord {
        id: "speakers".into(),
        native_id: "alsa_output.pci.analog".into(),
        name: "Speakers".into(),
        direction: AudioDirection::Playback,
        is_default: true,
        connected: true,
        volume: 0.7,
        muted: false,
        channels: 2,
        layout: "stereo".into(),
        sample_rate_hz: 48_000,
    };
    let (toggle, _, _) = plan_audio_device_item_set(
        AudioBackend::PulsePactl,
        &NamespacePath::parse("playback/speakers.muted").unwrap(),
        &sample_dev,
        &["toggle".into()],
        true,
    )
    .unwrap();
    assert_eq!(toggle.current, Some(json!(true)));
    let (item_r, prog, cmd_args) = plan_audio_device_item_set(
        AudioBackend::PulsePactl,
        &NamespacePath::parse("playback/speakers.volume").unwrap(),
        &sample_dev,
        &["0.35".into()],
        true,
    )
    .unwrap();
    assert_eq!(item_r.outcome, "planned_dry_run");
    assert_eq!(prog, "pactl");
    assert_eq!(
        cmd_args,
        vec!["set-sink-volume", "alsa_output.pci.analog", "35%"]
    );

    // 2. Appearance (desktop theme, wallpaper, and headless TTY color)
    let theme_r = adapter
        .namespace_set(
            &NamespacePath::parse("appearance.theme").unwrap(),
            &["dark".into()],
            None,
            true,
        )
        .unwrap();
    assert_eq!(theme_r.outcome, "planned_dry_run");
    assert!(
        theme_r
            .native_action
            .as_deref()
            .unwrap()
            .contains("gsettings set org.gnome.desktop.interface color-scheme prefer-dark")
    );

    let wp_r = adapter
        .namespace_set(
            &NamespacePath::parse("appearance.background.image").unwrap(),
            &["/home/sam/wall.png".into(), "contain".into()],
            None,
            true,
        )
        .unwrap();
    assert_eq!(wp_r.outcome, "planned_dry_run");
    assert_eq!(
        wp_r.current,
        Some(json!({"value": "/home/sam/wall.png", "fit": "contain"}))
    );

    let headless = LinuxAdapter::with_namespace_probe(
        InitSystem::Systemd,
        LinuxNamespaceProbe::headless_stone(),
    );
    let tty_bg = headless
        .namespace_set(
            &NamespacePath::parse("appearance.background.color").unwrap(),
            &["slate".into()],
            None,
            true,
        )
        .unwrap();
    assert_eq!(tty_bg.outcome, "planned_dry_run");
    assert_eq!(tty_bg.current, Some(json!("#708090")));
    assert!(tty_bg.native_action.as_deref().unwrap().contains("OSC 11"));

    // 3. Clock (timezone set + NTP sync action)
    let tz_r = headless
        .namespace_set(
            &NamespacePath::parse("clock.timezone").unwrap(),
            &["America/New_York".into()],
            None,
            true,
        )
        .unwrap();
    assert_eq!(tz_r.outcome, "planned_dry_run");
    assert!(tz_r.elevation_required);
    assert_eq!(
        tz_r.native_action.as_deref(),
        Some("timedatectl set-timezone America/New_York")
    );

    let sync_r = headless
        .namespace_run(
            &NamespacePath::parse("clock.sync").unwrap(),
            &["pool.ntp.org".into()],
            true,
        )
        .unwrap();
    assert_eq!(sync_r.outcome, "planned_dry_run");
    assert!(sync_r.elevation_required);
    assert!(
        sync_r
            .native_action
            .as_deref()
            .unwrap()
            .contains("pool.ntp.org")
    );

    // 4. Clipboard (set blob + clear action)
    let clip_set = adapter
        .namespace_set(
            &NamespacePath::parse("clipboard").unwrap(),
            &[],
            Some(("image/png", &[0x89, b'P', b'N', b'G'])),
            true,
        )
        .unwrap();
    assert_eq!(clip_set.outcome, "planned_dry_run");
    assert_eq!(
        clip_set.native_action.as_deref(),
        Some("wl-copy --type image/png")
    );

    let clip_clear = adapter
        .namespace_run(&NamespacePath::parse("clipboard.clear").unwrap(), &[], true)
        .unwrap();
    assert_eq!(clip_clear.outcome, "planned_dry_run");
    assert_eq!(clip_clear.native_action.as_deref(), Some("wl-copy --clear"));
}

#[test]
fn headless_s2_engine_returns_sibling_hint_and_reads_clock_and_tty_appearance() {
    use s2_engine::{S2Engine, S2Response};

    let headless = Arc::new(LinuxAdapter::with_namespace_probe(
        InitSystem::Systemd,
        LinuxNamespaceProbe::headless_stone(),
    ));
    let engine = S2Engine::isolated(headless);

    // `s2 set appearance.background.image foo.jpg` -> CapabilityUnavailable + sibling hint
    let err = engine
        .execute_str("set appearance.background.image foo.jpg")
        .unwrap_err();
    match err {
        S2Error::CapabilityUnavailable {
            namespace,
            siblings,
            ..
        } => {
            assert_eq!(namespace, "system.appearance.background.image");
            assert_eq!(siblings, vec!["system.appearance.background.color"]);
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }

    // `s2 get appearance` returns only TTY color properties
    let resp = engine.execute_str("get appearance").unwrap();
    match resp {
        S2Response::NamespaceRead(report) => {
            assert_eq!(report.backend, "linux/tty-ansi");
            match report.value {
                NamespaceValue::Subtree { entries } => {
                    assert!(entries.contains_key("background.color"));
                    assert!(entries.contains_key("foreground.color"));
                    assert!(!entries.contains_key("theme"));
                    assert!(!entries.contains_key("background.image"));
                }
                other => panic!("expected subtree, got {other:?}"),
            }
        }
        other => panic!("expected NamespaceRead, got {other:?}"),
    }

    // `s2 get clock` works everywhere
    let clock_resp = engine.execute_str("get clock").unwrap();
    assert!(matches!(clock_resp, S2Response::NamespaceRead(_)));
}

#[test]
fn passive_proc_desktop_inference_prevents_gsettings_shadowing_kde_plasma() {
    assert_eq!(
        infer_desktop_from_process_names(["systemd", "kwin_wayland", "plasmashell"]),
        Some("KDE")
    );
    assert_eq!(
        infer_desktop_from_process_names(["systemd", "gnome-shell"]),
        Some("GNOME")
    );
    assert_eq!(
        infer_desktop_from_process_names(["systemd", "Hyprland"]),
        Some("Hyprland")
    );
    assert_eq!(infer_desktop_from_process_names(["systemd", "sshd"]), None);

    // On CachyOS KDE Plasma 6 with GTK/gsettings also installed, passive KDE inference
    // must select `KdePlasma` even when `XDG_CURRENT_DESKTOP` is unset over bare SSH.
    let probe = LinuxNamespaceProbe::from_signals(&ProbeSignals {
        wayland_display: Some("wayland-1".into()),
        xdg_current_desktop: infer_desktop_from_process_names(["kwin_wayland", "plasmashell"])
            .map(str::to_owned),
        has_gsettings: true,
        has_kde_config: true,
        ..ProbeSignals::default()
    });
    assert_eq!(probe.appearance, AppearanceBackend::KdePlasma);

    // Plasma 6 `Colors:Window` BackgroundNormal luminance fallback
    assert_eq!(
        crate::desktop::kde::infer_theme_from_rgb_hex("#202326"),
        Some("dark")
    );
    assert_eq!(
        crate::desktop::kde::infer_theme_from_rgb_hex("#eff0f1"),
        Some("light")
    );
    assert_eq!(
        crate::desktop::kde::infer_theme_from_rgb_hex("invalid"),
        None
    );
}

#[test]
fn get_console_namespace_from_handles_screen_mime_hints_and_vts_collection() {
    let root = crate::test_support::unique_path("linux-ns-console-test");
    let dev_root = root.join("dev");
    let sys_root = root.join("sys");
    fs::create_dir_all(&dev_root).unwrap();
    fs::create_dir_all(sys_root.join("class/tty/tty0")).unwrap();
    fs::write(sys_root.join("class/tty/tty0/active"), "tty1\n").unwrap();

    // 1x4 screen: "OK! " with green 'O','K', default '!',' '
    let vcsa1: Vec<u8> = vec![
        1, 4, 2, 0, // rows=1, cols=4, cursor=(2,0)
        b'O', 0x0A, b'K', 0x0A, b'!', 0x07, b' ', 0x07,
    ];
    fs::write(dev_root.join("vcsa1"), &vcsa1).unwrap();

    let probe = LinuxNamespaceProbe::headless_stone();

    let screen_path = NamespacePath::parse("console.screen").unwrap();
    let rep = get_console_namespace_from(&probe, "stone", &screen_path, None, &dev_root, &sys_root)
        .expect("get system.console");
    assert_eq!(rep.namespace, "system.console.screen");
    assert_eq!(rep.backend, "linux/vcsa+vcsu");
    match rep.value {
        NamespaceValue::ConsoleScreen(s) => {
            assert_eq!(s.id, "tty1");
            assert_eq!(s.lines, vec!["OK!"]);
        }
        other => panic!("expected ConsoleScreen, got {other:?}"),
    }

    let keyed_path = NamespacePath::parse("console/tty1.screen").unwrap();
    let plain_rep = get_console_namespace_from(
        &probe,
        "stone",
        &keyed_path,
        Some("text/plain"),
        &dev_root,
        &sys_root,
    )
    .expect("get console/tty1 as text/plain");
    match plain_rep.value {
        NamespaceValue::Blob {
            mime, raw_bytes, ..
        } => {
            assert_eq!(mime, "text/plain");
            assert_eq!(raw_bytes, b"OK!");
        }
        other => panic!("expected Blob, got {other:?}"),
    }

    let ansi_rep = get_console_namespace_from(
        &probe,
        "stone",
        &keyed_path,
        Some("text/x-ansi"),
        &dev_root,
        &sys_root,
    )
    .expect("get console/tty1 as text/x-ansi");
    match ansi_rep.value {
        NamespaceValue::Blob { mime, text, .. } => {
            assert_eq!(mime, "text/x-ansi");
            assert!(text.unwrap_or_default().contains("\x1b[92;40mOK"));
        }
        other => panic!("expected Blob, got {other:?}"),
    }

    let vts_path = NamespacePath::parse("console.inventory").unwrap();
    let vts_rep =
        get_console_namespace_from(&probe, "stone", &vts_path, None, &dev_root, &sys_root)
            .expect("get console.inventory");
    assert_eq!(vts_rep.kind, NamespaceKind::Collection);
    match vts_rep.value {
        NamespaceValue::Subtree { entries } => {
            assert_eq!(entries.get("count"), Some(&json!(1)));
            assert_eq!(entries.get("active"), Some(&json!("tty1")));
        }
        other => panic!("expected Subtree, got {other:?}"),
    }

    let vt1_path = NamespacePath::parse("console/tty1").unwrap();
    let vt1_rep =
        get_console_namespace_from(&probe, "stone", &vt1_path, None, &dev_root, &sys_root)
            .expect("get console/tty1");
    match vt1_rep.value {
        NamespaceValue::Subtree { entries } => {
            assert_eq!(entries.get("id"), Some(&json!("tty1")));
            assert_eq!(entries.get("readable"), Some(&json!(true)));
        }
        other => panic!("expected Subtree, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn virtual_display_namespace_report_and_capabilities_are_zero_idle_and_read_only() {
    let root = crate::test_support::unique_path("linux-ns-vd-test");
    let hdmi = root.join("class/drm/card0-HDMI-A-2");
    fs::create_dir_all(&hdmi).unwrap();
    fs::write(hdmi.join("status"), "connected\n").unwrap();
    fs::write(hdmi.join("dpms"), "Off\n").unwrap();

    let available_probe = crate::desktop::probe_virtual_display_runtimes(&["weston", "Xvfb"]);
    let rep = get_virtual_display_namespace_from(&available_probe, &root);
    assert_eq!(rep.namespace, "system.display.virtual");
    assert_eq!(rep.backend, "linux/virtual-weston-headless");
    assert_eq!(rep.access, NamespaceAccess::Ro);
    match rep.value {
        NamespaceValue::Subtree { entries } => {
            assert_eq!(entries.get("active"), Some(&json!(false)));
            assert_eq!(entries.get("demand_activated"), Some(&json!(true)));
            assert_eq!(entries.get("available"), Some(&json!(true)));
            assert_eq!(
                entries.get("backend"),
                Some(&json!("linux/virtual-weston-headless"))
            );
            assert_eq!(
                entries.get("detected_runtimes"),
                Some(&json!(["weston", "Xvfb"]))
            );
            assert_eq!(
                entries.get("drm_connected_outputs"),
                Some(&json!(["HDMI-A-2"]))
            );
            assert_eq!(entries.get("drm_dpms_sleeping"), Some(&json!(["HDMI-A-2"])));
            assert!(
                entries
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .contains("HDMI-A-2")
            );
        }
        other => panic!("expected Subtree, got {other:?}"),
    }

    let unavail_probe = crate::desktop::probe_virtual_display_runtimes(&[]);
    let unavail_rep = get_virtual_display_namespace_from(&unavail_probe, &root);
    match unavail_rep.value {
        NamespaceValue::Subtree { entries } => {
            assert_eq!(entries.get("active"), Some(&json!(false)));
            assert_eq!(entries.get("available"), Some(&json!(false)));
            assert_eq!(entries.get("detected_runtimes"), Some(&json!([])));
        }
        other => panic!("expected Subtree, got {other:?}"),
    }

    // Adapter-level integration: advertised in capabilities, readable via `display.virtual`, read-only on set.
    let headless = LinuxAdapter::with_namespace_probe(
        InitSystem::Systemd,
        LinuxNamespaceProbe::headless_stone(),
    );
    let caps = headless.namespace_capabilities();
    let vd_desc = caps
        .iter()
        .find(|d| d.namespace == "system.display.virtual")
        .expect("system.display.virtual descriptor");
    assert_eq!(vd_desc.access, NamespaceAccess::Ro);

    let vd_path = NamespacePath::parse("display.virtual").unwrap();
    let live_rep = headless.namespace_get(&vd_path, None).unwrap();
    assert_eq!(live_rep.namespace, "system.display.virtual");
    let set_err = headless
        .namespace_set(&vd_path, &["on".into()], None, true)
        .unwrap_err();
    assert!(matches!(set_err, S2Error::Query { .. }));

    let _ = fs::remove_dir_all(&root);
}
