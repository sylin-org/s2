use crate::*;
use s2_engine::MediaAdapter;

#[test]
fn live_wave1_namespace_capabilities_and_secret_sensitivity() {
    let adapter = WindowsAdapter::new();
    let caps = adapter.namespace_capabilities();
    assert!(caps.len() >= 18, "expected full Wave-1 capability catalog");

    let audio = caps
        .iter()
        .find(|c| c.namespace == "system.audio.playback.volume")
        .expect("system.audio.playback.volume descriptor");
    assert_eq!(audio.backend, "windows/wasapi");

    let app = caps
        .iter()
        .find(|c| c.namespace == "system.appearance.theme")
        .expect("system.appearance.theme descriptor");
    assert_eq!(app.backend, "windows/dwm+desktop");

    let clk = caps
        .iter()
        .find(|c| c.namespace == "system.clock.utc")
        .expect("system.clock.utc descriptor");
    assert_eq!(clk.backend, "windows/win32-clock+w32tm");

    for clip_ns in [
        "system.clipboard",
        "system.clipboard.formats",
        "system.clipboard.clear",
    ] {
        let desc = caps
            .iter()
            .find(|c| c.namespace == clip_ns)
            .unwrap_or_else(|| panic!("missing descriptor for {clip_ns}"));
        assert_eq!(desc.backend, "windows/win32-clipboard");
        assert_eq!(
            desc.sensitivity,
            s2_spec::NamespaceSensitivity::Secret,
            "{clip_ns} must keep NamespaceSensitivity::Secret"
        );
    }
}

#[test]
fn live_wave1_audio_reads_and_dry_run_plans() {
    let _guard = crate::tests::live_audio_lock();
    let adapter = WindowsAdapter::new();
    let devices = adapter
        .namespace_audio_devices()
        .expect("namespace_audio_devices");
    let subtree = adapter
        .namespace_get(&NamespacePath::parse("system.audio").unwrap(), None)
        .expect("system.audio subtree");
    assert_eq!(subtree.backend, "windows/wasapi");
    if let s2_spec::NamespaceValue::Subtree { ref entries } = subtree.value {
        assert!(entries.contains_key("volume"));
        assert!(entries.contains_key("muted"));
        assert!(entries.contains_key("playback"));
        assert!(entries.contains_key("recording"));
        assert!(entries.contains_key("playback_count"));
        assert!(entries.contains_key("recording_count"));
    } else {
        panic!("expected Subtree for system.audio");
    }

    if let Some(first_pb) = devices
        .iter()
        .find(|d| d.direction == s2_spec::AudioDirection::Playback)
    {
        assert!(!first_pb.id.is_empty());
        assert!(!first_pb.native_id.is_empty());
        assert!((0.0..=1.0).contains(&first_pb.volume));

        // Keyed item read by slug, native_id, and exact name
        let item_path =
            NamespacePath::parse(&format!("system.audio.playback/{}", first_pb.id)).unwrap();
        let item = adapter
            .namespace_get(&item_path, None)
            .expect("audio device item read");
        assert!(matches!(
            item.value,
            s2_spec::NamespaceValue::Subtree { .. }
        ));

        let vol_path =
            NamespacePath::parse(&format!("system.audio.playback/{}.volume", first_pb.id)).unwrap();
        let vol = adapter
            .namespace_get(&vol_path, None)
            .expect("audio device volume read");
        assert!(matches!(vol.value, s2_spec::NamespaceValue::Float { .. }));

        // Dry-run writes must NEVER mutate live state
        let plan_vol = adapter
            .namespace_set(
                &NamespacePath::parse("playback.volume").unwrap(),
                &["50%".into()],
                None,
                true,
            )
            .expect("dry-run playback.volume");
        assert!(plan_vol.dry_run);
        assert_eq!(plan_vol.outcome, "planned_dry_run");
        assert_eq!(plan_vol.current, Some(serde_json::json!(0.5)));

        let plan_mute = adapter
            .namespace_set(
                &NamespacePath::parse("playback.muted").unwrap(),
                &["toggle".into()],
                None,
                true,
            )
            .expect("dry-run playback.muted");
        assert!(plan_mute.dry_run);
        assert_eq!(plan_mute.outcome, "planned_dry_run");

        let plan_item_vol = adapter
            .namespace_set(&vol_path, &["0.42".into()], None, true)
            .expect("dry-run device item volume");
        assert!(plan_item_vol.dry_run);
        assert_eq!(plan_item_vol.outcome, "planned_dry_run");

        let plan_def = adapter
            .namespace_set(
                &NamespacePath::parse("playback.default").unwrap(),
                std::slice::from_ref(&first_pb.id),
                None,
                true,
            )
            .expect("dry-run default playback");
        assert!(plan_def.dry_run);
        assert_eq!(plan_def.outcome, "planned_dry_run");
    }
}

#[test]
fn live_wave1_appearance_reads_and_dry_run_plans() {
    let adapter = WindowsAdapter::new();
    let subtree = adapter
        .namespace_get(&NamespacePath::parse("appearance").unwrap(), None)
        .expect("system.appearance");
    assert_eq!(subtree.backend, "windows/dwm+desktop");
    if let s2_spec::NamespaceValue::Subtree { ref entries } = subtree.value {
        for k in [
            "theme",
            "background_image",
            "background_fit",
            "background_color",
            "foreground_color",
        ] {
            assert!(entries.contains_key(k), "missing appearance key `{k}`");
        }
    } else {
        panic!("expected Subtree for system.appearance");
    }

    let theme = adapter
        .namespace_get(&NamespacePath::parse("appearance.theme").unwrap(), None)
        .expect("appearance.theme");
    assert!(matches!(
        theme.value,
        s2_spec::NamespaceValue::String { ref value } if value == "dark" || value == "light"
    ));

    let bg_color = adapter
        .namespace_get(
            &NamespacePath::parse("appearance.background.color").unwrap(),
            None,
        )
        .expect("background.color");
    assert!(matches!(
        bg_color.value,
        s2_spec::NamespaceValue::Color { ref value } if value.starts_with('#') && value.len() == 7
    ));

    let fg_color = adapter
        .namespace_get(
            &NamespacePath::parse("appearance.foreground.color").unwrap(),
            None,
        )
        .expect("foreground.color");
    assert!(matches!(
        fg_color.value,
        s2_spec::NamespaceValue::Color { ref value } if value.starts_with('#') && value.len() == 7
    ));

    // Dry-run plans (zero live mutation)
    let plan_theme = adapter
        .namespace_set(
            &NamespacePath::parse("appearance.theme").unwrap(),
            &["toggle".into()],
            None,
            true,
        )
        .expect("dry-run theme");
    assert_eq!(plan_theme.outcome, "planned_dry_run");

    let plan_bg = adapter
        .namespace_set(
            &NamespacePath::parse("appearance.background.color").unwrap(),
            &["slate".into()],
            None,
            true,
        )
        .expect("dry-run bg color");
    assert_eq!(plan_bg.outcome, "planned_dry_run");
    assert_eq!(plan_bg.current, Some(serde_json::json!("#708090")));

    let plan_fg = adapter
        .namespace_set(
            &NamespacePath::parse("appearance.foreground.color").unwrap(),
            &["1e1e2e".into()],
            None,
            true,
        )
        .expect("dry-run fg color");
    assert_eq!(plan_fg.outcome, "planned_dry_run");
    assert_eq!(plan_fg.current, Some(serde_json::json!("#1e1e2e")));

    // Dry-run wallpaper against an existing file (Cargo.toml)
    let cargo_toml = env!("CARGO_MANIFEST_DIR").to_owned() + "\\Cargo.toml";
    let plan_wp = adapter
        .namespace_set(
            &NamespacePath::parse("appearance.background.image").unwrap(),
            &[cargo_toml, "contain".into()],
            None,
            true,
        )
        .expect("dry-run wallpaper");
    assert_eq!(plan_wp.outcome, "planned_dry_run");
}

#[test]
fn live_wave1_clock_reads_and_dry_run_plans() {
    let adapter = WindowsAdapter::new();
    let subtree = adapter
        .namespace_get(&NamespacePath::parse("clock").unwrap(), None)
        .expect("system.clock");
    assert_eq!(subtree.backend, "windows/win32-clock+w32tm");
    if let s2_spec::NamespaceValue::Subtree { ref entries } = subtree.value {
        for k in ["utc", "local", "timezone", "ntp_synced", "ntp_server"] {
            assert!(entries.contains_key(k), "missing clock key `{k}`");
        }
    } else {
        panic!("expected Subtree for system.clock");
    }

    let utc = adapter
        .namespace_get(&NamespacePath::parse("clock.utc").unwrap(), None)
        .expect("clock.utc");
    assert!(matches!(
        utc.value,
        s2_spec::NamespaceValue::DateTime { ref value } if value.ends_with('Z')
    ));

    let local = adapter
        .namespace_get(&NamespacePath::parse("clock.local").unwrap(), None)
        .expect("clock.local");
    assert!(matches!(
        local.value,
        s2_spec::NamespaceValue::DateTime { ref value } if value.len() == 25
    ));

    let tz = adapter
        .namespace_get(&NamespacePath::parse("clock.timezone").unwrap(), None)
        .expect("clock.timezone");
    assert!(matches!(
        tz.value,
        s2_spec::NamespaceValue::String { ref value } if !value.is_empty()
    ));

    let plan_tz = adapter
        .namespace_set(
            &NamespacePath::parse("clock.timezone").unwrap(),
            &["UTC".into()],
            None,
            true,
        )
        .expect("dry-run timezone");
    assert_eq!(plan_tz.outcome, "planned_dry_run");
    assert!(plan_tz.elevation_required);
    assert!(
        plan_tz
            .native_action
            .as_deref()
            .unwrap()
            .contains("tzutil /s")
    );

    let plan_sync_srv = adapter
        .namespace_run(
            &NamespacePath::parse("clock.sync").unwrap(),
            &["time.cloudflare.com".into()],
            true,
        )
        .expect("dry-run clock.sync server");
    assert_eq!(plan_sync_srv.outcome, "planned_dry_run");
    assert!(plan_sync_srv.elevation_required);
    assert_eq!(
        plan_sync_srv.native_action.as_deref(),
        Some(
            "w32tm /config /manualpeerlist:time.cloudflare.com /syncfromflags:manual /update && w32tm /resync"
        )
    );

    let plan_sync_default = adapter
        .namespace_run(&NamespacePath::parse("clock.sync").unwrap(), &[], true)
        .expect("dry-run clock.sync default");
    assert_eq!(
        plan_sync_default.native_action.as_deref(),
        Some("w32tm /resync")
    );
}

#[test]
fn live_wave1_clipboard_reads_and_dry_run_plans() {
    let adapter = WindowsAdapter::new();
    let mimes = adapter
        .namespace_clipboard_mimes()
        .expect("namespace_clipboard_mimes");
    let mime_report = adapter
        .namespace_get(&NamespacePath::parse("clipboard.formats").unwrap(), None)
        .expect("clipboard.formats");
    assert_eq!(mime_report.backend, "windows/win32-clipboard");
    assert_eq!(
        mime_report.sensitivity,
        s2_spec::NamespaceSensitivity::Secret
    );
    if let s2_spec::NamespaceValue::MimeList { entries } = mime_report.value {
        assert_eq!(entries.len(), mimes.len());
    } else {
        panic!("expected MimeList");
    }

    // Read live clipboard (either Blob or Null if empty; never mutates)
    let clip = adapter
        .namespace_get(&NamespacePath::parse("clipboard").unwrap(), None)
        .expect("clipboard get");
    assert_eq!(clip.sensitivity, s2_spec::NamespaceSensitivity::Secret);
    assert!(matches!(
        clip.value,
        s2_spec::NamespaceValue::Blob { .. } | s2_spec::NamespaceValue::Null
    ));

    // Dry-run set & clear must never touch the real clipboard
    let plan_set = adapter
        .namespace_set(
            &NamespacePath::parse("clipboard").unwrap(),
            &[],
            Some(("image/png", &[0x89, b'P', b'N', b'G'])),
            true,
        )
        .expect("dry-run clipboard set");
    assert!(plan_set.dry_run);
    assert_eq!(plan_set.outcome, "planned_dry_run");

    let plan_clear = adapter
        .namespace_run(&NamespacePath::parse("clipboard.clear").unwrap(), &[], true)
        .expect("dry-run clipboard clear");
    assert!(plan_clear.dry_run);
    assert_eq!(plan_clear.outcome, "planned_dry_run");
}

#[test]
fn live_wave1_probe_diagnostic_and_engine_integration() {
    let _guard = crate::tests::live_audio_lock();
    let engine = s2_engine::S2Engine::isolated(std::sync::Arc::new(WindowsAdapter::new()));
    let adapter = WindowsAdapter::new();

    let devices = adapter.namespace_audio_devices().expect("audio devices");
    let audio = adapter
        .namespace_get(&NamespacePath::parse("system.audio").unwrap(), None)
        .expect("audio");
    let appearance = adapter
        .namespace_get(&NamespacePath::parse("system.appearance").unwrap(), None)
        .expect("appearance");
    let clock = adapter
        .namespace_get(&NamespacePath::parse("system.clock").unwrap(), None)
        .expect("clock");
    let clip_mimes = adapter
        .namespace_clipboard_mimes()
        .expect("clipboard mimes");

    // Verify audio device friendly names were decoded (not falling back to raw GUIDs unless truly unnamed)
    for dev in &devices {
        assert!(!dev.id.is_empty());
        assert!(
            dev.id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "slug `{}` must be shell-safe lowercase ASCII",
            dev.id
        );
        // Lookup by native_id (via bracket selector, since native_id contains dots)
        let by_native = adapter
            .namespace_get(
                &NamespacePath::parse(&format!(
                    "system.audio.{}[{}].muted",
                    dev.direction.as_str(),
                    dev.native_id
                ))
                .unwrap(),
                None,
            )
            .expect("lookup by native_id");
        assert!(matches!(
            by_native.value,
            s2_spec::NamespaceValue::Bool { .. }
        ));

        // Lookup by exact friendly name (via NamespacePath item_key)
        let by_name_path = NamespacePath {
            canonical: format!("system.audio.inventory/{}.volume", dev.name),
            collection: Some("system.audio.inventory".into()),
            item_key: Some(dev.name.clone()),
            member: Some("volume".into()),
        };
        let by_name = adapter
            .namespace_get(&by_name_path, None)
            .expect("lookup by exact friendly name");
        assert!(matches!(
            by_name.value,
            s2_spec::NamespaceValue::Float { .. }
        ));
    }

    // Verify S2Engine query integration
    let caps_resp = engine
        .execute_str("capability.inventory")
        .expect("s2 capability.inventory");
    assert!(matches!(caps_resp, s2_engine::S2Response::QueryResult { count, .. } if count >= 18));

    let audio_resp = engine.execute_str("audio").expect("s2 audio");
    assert!(matches!(
        audio_resp,
        s2_engine::S2Response::NamespaceRead(_)
    ));

    let devs_resp = engine
        .execute_str("audio.inventory")
        .expect("s2 audio.inventory");
    assert!(matches!(
        devs_resp,
        s2_engine::S2Response::QueryResult { .. }
    ));

    let app_resp = engine.execute_str("appearance").expect("s2 appearance");
    assert!(matches!(app_resp, s2_engine::S2Response::NamespaceRead(_)));

    let clock_resp = engine.execute_str("clock").expect("s2 clock");
    assert!(matches!(
        clock_resp,
        s2_engine::S2Response::NamespaceRead(_)
    ));

    let clip_mime_resp = engine
        .execute_str("clipboard.formats")
        .expect("s2 clipboard.formats");
    assert!(matches!(
        clip_mime_resp,
        s2_engine::S2Response::QueryResult { .. }
    ));

    println!("=== LIVE WAVE-1 PROBE ===");
    println!("audio_devices ({}): {:#?}", devices.len(), devices);
    println!(
        "system.audio: {}",
        serde_json::to_string(&audio.value).unwrap()
    );
    println!(
        "system.appearance: {}",
        serde_json::to_string(&appearance.value).unwrap()
    );
    println!(
        "system.clock: {}",
        serde_json::to_string(&clock.value).unwrap()
    );
    println!(
        "system.clipboard.formats ({}): {}",
        clip_mimes.len(),
        serde_json::to_string(&clip_mimes).unwrap()
    );
}

#[test]
fn live_wasapi_loopback_tap_opens_and_stops_cleanly() {
    let _guard = crate::tests::live_audio_lock();
    use futures_util::StreamExt;
    use std::sync::atomic::Ordering;

    let adapter = WindowsAdapter::new();
    let devices = adapter
        .namespace_audio_devices()
        .expect("namespace_audio_devices");
    let Some(default_pb) = devices
        .iter()
        .find(|d| d.direction == AudioDirection::Playback && d.is_default)
    else {
        // Headless Windows VMs (e.g. GitHub Actions) have no active playback endpoint:
        // verify audio capture fails honestly rather than panicking or fabricating audio.
        let (tx, _rx) = broadcast::channel::<Arc<RawAudioChunk>>(4);
        let stop = Arc::new(AtomicBool::new(false));
        assert!(
            adapter
                .start_audio_capture(None, AudioDirection::Playback, tx, stop)
                .is_err(),
            "expected honest error when no default playback endpoint exists"
        );
        return;
    };
    assert!(default_pb.channels >= 1);
    assert!(default_pb.sample_rate_hz >= 8_000);
    assert!(!default_pb.layout.is_empty());

    // 1. Direct WASAPI loopback tap lifecycle on default playback endpoint.
    let (tx, mut rx) = broadcast::channel::<Arc<RawAudioChunk>>(16);
    let stop = Arc::new(AtomicBool::new(false));
    let (info, join_handle) = adapter
        .start_audio_capture(None, AudioDirection::Playback, tx, Arc::clone(&stop))
        .expect("start_audio_capture(None, Playback)");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let chunk =
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), rx.recv()).await });

    // Shared-mode and Bluetooth endpoints can take several device periods to release.
    // Signal before checking the received data so even a timeout requests teardown.
    stop.store(true, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !join_handle.is_finished() {
        assert!(
            std::time::Instant::now() < deadline,
            "WASAPI worker still running after 3s"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    join_handle
        .join()
        .expect("s2-wasapi-tap thread should exit cleanly");

    println!(
        "=== LIVE WASAPI LOOPBACK TAP ===\ndefault_device: {:?}\ncapture_info: {:?}",
        default_pb, info
    );

    assert_eq!(info.device_id, default_pb.id);
    assert_eq!(info.native_channels, default_pb.channels);
    assert_eq!(info.sample_rate_hz, default_pb.sample_rate_hz);
    assert!(info.native_channels >= 1);
    assert!(info.sample_rate_hz >= 8_000);

    let chunk = chunk
        .expect("timed out waiting for first RawAudioChunk")
        .expect("broadcast recv failed");
    assert_eq!(chunk.device_id, info.device_id);
    assert_eq!(chunk.sample_rate_hz, info.sample_rate_hz);
    assert_eq!(chunk.native_channels, info.native_channels);
    assert!(!chunk.samples.is_empty());
    assert_eq!(chunk.samples.len() % usize::from(info.native_channels), 0);
    assert!(chunk.samples.iter().all(|s| s.is_finite()));

    // 2. End-to-end S2Engine `watch playback.spectrum bins=8 take 2 every 30ms within 2s`.
    let engine = Arc::new(s2_engine::S2Engine::isolated(Arc::new(
        WindowsAdapter::new(),
    )));
    let spec = match engine
        .execute_str("watch playback.spectrum bins=8 take 2 every 30ms within 2s")
        .expect("parse watch playback.spectrum")
    {
        s2_engine::S2Response::WatchRequired(spec) => spec,
        other => panic!("expected WatchRequired, got {other:?}"),
    };

    let events = rt.block_on(async {
        let mut stream = engine.watch(spec);
        let mut collected = Vec::new();
        while let Some(item) = stream.next().await {
            collected.push(item.expect("spectrum stream event"));
        }
        collected
    });

    assert_eq!(events.len(), 2, "expected take=2 spectrum frames");
    for ev in &events {
        assert_eq!(ev.domain, "system.audio.playback.spectrum");
        assert_eq!(ev.key, info.device_id);
        let bands = ev.row["bands"]
            .as_array()
            .expect("spectrum frame bands array");
        assert_eq!(bands.len(), 8);
        assert!(ev.row["rms"].as_f64().is_some());
        assert!(ev.row["peak"].as_f64().is_some());
    }
    assert_eq!(
        engine.audio_tap_hub().active_tap_count(),
        0,
        "demand-activated WASAPI tap must tear down when last subscriber drops"
    );
}

#[test]
fn live_display_capabilities_monitors_and_gdi_preview_capture() {
    let adapter = WindowsAdapter::new();

    // 1. Capabilities catalog advertises all 4 display descriptors under `windows/gdi`.
    let caps = adapter.namespace_capabilities();
    for ns in [
        "system.display",
        "system.display.inventory",
        "system.display.capture",
        "system.display.preview",
    ] {
        let desc = caps
            .iter()
            .find(|c| c.namespace == ns)
            .unwrap_or_else(|| panic!("missing display capability descriptor `{ns}`"));
        assert_eq!(desc.backend, "windows/gdi");
    }

    // 2. Enumerate active display monitors on this live Windows desktop.
    let monitors = adapter
        .namespace_display_monitors()
        .expect("namespace_display_monitors");
    assert!(
        !monitors.is_empty(),
        "expected >= 1 active display monitor on Windows host"
    );
    assert_eq!(monitors[0].id, "mon-1");
    for (i, mon) in monitors.iter().enumerate() {
        assert_eq!(mon.id, format!("mon-{}", i + 1));
        assert!(!mon.native_id.is_empty());
        assert!(!mon.name.is_empty());
        assert!(mon.width > 0);
        assert!(mon.height > 0);
        assert!(mon.scale >= 1.0);
    }

    // 3. Capture a fast 320px RGB preview of the primary monitor via Win32 GDI.
    let t0 = std::time::Instant::now();
    let img = adapter
        .capture_display_screenshot(None, DisplayCaptureOptions::preview())
        .expect("capture_display_screenshot(None, preview)");
    let elapsed = t0.elapsed();

    assert_eq!(img.monitor_id, monitors[0].id);
    assert_eq!(img.width, 320.min(monitors[0].width));
    assert!(img.height > 0);
    assert_eq!(img.native_width, monitors[0].width);
    assert_eq!(img.native_height, monitors[0].height);
    assert_eq!(
        img.rgb.len(),
        (img.width as usize) * (img.height as usize) * 3
    );
    assert!(!img.rgb.is_empty());
    assert!(
        elapsed < Duration::from_secs(2),
        "expected fast GDI preview capture, took {elapsed:?}"
    );

    // 4. Explicit `"primary"` and monitor ID matching succeed; unknown monitor returns error.
    let by_id = adapter
        .capture_display_screenshot(Some("mon-1"), DisplayCaptureOptions::preview())
        .expect("capture by mon-1");
    assert_eq!(by_id.monitor_id, "mon-1");
    assert_eq!(by_id.width, img.width);
    assert_eq!(by_id.height, img.height);

    let by_primary = adapter
        .capture_display_screenshot(Some("primary"), DisplayCaptureOptions::default())
        .expect("capture 1:1 BitBlt via primary");
    assert_eq!(by_primary.monitor_id, monitors[0].id);
    assert!(by_primary.width > 0 && by_primary.height > 0);
    assert_eq!(
        by_primary.rgb.len(),
        (by_primary.width as usize) * (by_primary.height as usize) * 3
    );

    let missing = adapter
        .capture_display_screenshot(Some("mon-999"), DisplayCaptureOptions::preview())
        .expect_err("expected error for unknown monitor");
    assert!(
        matches!(missing, S2Error::CapabilityUnavailable { ref reason, .. } if reason.contains("mon-1")),
        "expected CapabilityUnavailable mentioning available monitor mon-1, got {missing:?}"
    );

    // 5. End-to-end S2Engine integration (`display`, `display.inventory`, `get display.preview`).
    let engine = s2_engine::S2Engine::isolated(Arc::new(WindowsAdapter::new()));
    let disp_resp = engine.execute_str("display").expect("s2 display");
    assert!(matches!(disp_resp, s2_engine::S2Response::NamespaceRead(_)));

    let mons_resp = engine
        .execute_str("display.inventory")
        .expect("s2 display.inventory");
    assert!(matches!(
        mons_resp,
        s2_engine::S2Response::QueryResult { count, .. } if count == monitors.len()
    ));

    let prev_resp = engine
        .execute_str("get display.preview")
        .expect("s2 get display.preview");
    match prev_resp {
        s2_engine::S2Response::NamespaceRead(report) => match report.value {
            s2_spec::NamespaceValue::Blob {
                mime,
                bytes,
                raw_bytes,
                ..
            } => {
                assert_eq!(mime, "image/png");
                assert!(bytes > 8);
                assert_eq!(
                    &raw_bytes[..8],
                    &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
                );
            }
            other => panic!("expected Blob PNG for display.preview, got {other:?}"),
        },
        other => panic!("expected NamespaceRead for get display.preview, got {other:?}"),
    }

    // 6. Display encoder catalog and compression ladder select Windows WIC PNG & JPEG.
    assert_eq!(
        adapter.display_encoders(),
        vec![
            "windows/wic-png".to_owned(),
            "windows/wic-jpeg".to_owned(),
            "rust/deflate-png".to_owned(),
            "rust/raw-png".to_owned(),
        ]
    );
    let ladder_png = s2_engine::display::encode_display_with_ladder(
        &adapter,
        &img,
        DisplayCaptureOptions::preview(),
        false,
    );
    assert_eq!(ladder_png.encoder, "windows/wic-png");
    assert_eq!(ladder_png.mime, "image/png");
    assert_eq!(
        &ladder_png.bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
    );

    let ladder_jpeg = s2_engine::display::encode_display_with_ladder(
        &adapter,
        &img,
        DisplayCaptureOptions::preview(),
        true,
    );
    assert_eq!(ladder_jpeg.encoder, "windows/wic-jpeg");
    assert_eq!(ladder_jpeg.mime, "image/jpeg");
    assert_eq!(&ladder_jpeg.bytes[..3], &[0xFF, 0xD8, 0xFF]);
    assert_eq!(
        &ladder_jpeg.bytes[ladder_jpeg.bytes.len() - 2..],
        &[0xFF, 0xD9]
    );
}
