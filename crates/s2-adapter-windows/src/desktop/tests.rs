use super::{build_virtual_display_read_report, namespace_get, namespace_set};
use crate::appearance::parse_hex_rgb;
use crate::audio::{deduplicate_slugs, parse_mute_token, parse_volume_level, slugify_device_name};
use crate::system_name::HOSTNAME_BACKEND;
use crate::{appearance, audio, clipboard, clock};
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespacePath, NamespaceSensitivity, NamespaceValue,
    normalize_color_token,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_ENDPOINT_CREATE_FAILED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE,
};
use windows::core::{GUID, HRESULT};

#[test]
fn slugify_and_deduplicate_device_names() {
    assert_eq!(slugify_device_name("Stereo Mix"), "stereo-mix");
    assert_eq!(
        slugify_device_name("Speakers (Realtek Audio)"),
        "speakers-realtek-audio"
    );
    assert_eq!(
        slugify_device_name("  USB-C   Headset (2.4GHz)!! "),
        "usb-c-headset-2-4ghz"
    );
    assert_eq!(slugify_device_name("   "), "audio-device");

    let slugs = deduplicate_slugs([
        "Speakers (Realtek Audio)",
        "Stereo Mix",
        "Speakers (Realtek Audio)",
        "Speakers (Realtek Audio)",
    ]);
    assert_eq!(
        slugs,
        vec![
            "speakers-realtek-audio",
            "stereo-mix",
            "speakers-realtek-audio-2",
            "speakers-realtek-audio-3",
        ]
    );
}

#[test]
fn parse_volume_and_mute_tokens() {
    assert_eq!(
        parse_volume_level("system.audio.playback.volume", "0.5").unwrap(),
        0.5
    );
    assert_eq!(
        parse_volume_level("system.audio.playback.volume", "50%").unwrap(),
        0.5
    );
    assert_eq!(
        parse_volume_level("system.audio.playback.volume", "0%").unwrap(),
        0.0
    );
    assert_eq!(
        parse_volume_level("system.audio.playback.volume", "100%").unwrap(),
        1.0
    );
    assert_eq!(
        parse_volume_level("system.audio.playback.volume", "12.5%").unwrap(),
        0.125
    );
    assert!(parse_volume_level("system.audio.playback.volume", "-0.1").is_err());
    assert!(parse_volume_level("system.audio.playback.volume", "1.5").is_err());
    assert!(parse_volume_level("system.audio.playback.volume", "120%").is_err());
    assert!(parse_volume_level("system.audio.playback.volume", "NaN").is_err());

    assert!(parse_mute_token("system.audio.playback.muted", "true", false).unwrap());
    assert!(parse_mute_token("system.audio.playback.muted", "on", false).unwrap());
    assert!(!parse_mute_token("system.audio.playback.muted", "off", true).unwrap());
    assert!(!parse_mute_token("system.audio.playback.muted", "false", true).unwrap());
    assert!(parse_mute_token("system.audio.playback.muted", "toggle", false).unwrap());
    assert!(!parse_mute_token("system.audio.playback.muted", "toggle", true).unwrap());
    assert!(parse_mute_token("system.audio.playback.muted", "maybe", false).is_err());
}

#[test]
fn color_and_wallpaper_fit_mapping() {
    let hex = normalize_color_token("1E1E2E").unwrap();
    assert_eq!(hex, "#1e1e2e");
    assert_eq!(parse_hex_rgb(&hex).unwrap(), (0x1e, 0x1e, 0x2e));
    assert_eq!(
        parse_hex_rgb(&normalize_color_token("copper").unwrap()).unwrap(),
        (0xb8, 0x73, 0x33)
    );

    for (fit, style, tile) in [
        ("cover", "10", "0"),
        ("contain", "6", "0"),
        ("fill", "2", "0"),
        ("tile", "0", "1"),
        ("center", "0", "0"),
        ("span", "22", "0"),
    ] {
        assert_eq!(appearance::fit_to_wallpaper_style(fit), Some((style, tile)));
        assert_eq!(appearance::wallpaper_style_to_fit(style, tile), fit);
    }
    assert_eq!(appearance::fit_to_wallpaper_style("stretch"), None);
}

#[test]
fn parse_w32tm_status_cases() {
    let synced_out = "\
Leap Indicator: 0(no warning)
Stratum: 3 (secondary reference - syncd by (S)NTP)
Precision: -23 (119.209ns per tick)
Source: time.windows.com,0x9
";
    assert_eq!(
        clock::parse_w32tm_status(synced_out, true),
        (true, "time.windows.com".into())
    );

    let cmos_out = "\
Leap Indicator: 3(not synchronized)
Stratum: 0 (unspecified)
Source: Local CMOS Clock
";
    assert_eq!(
        clock::parse_w32tm_status(cmos_out, true),
        (false, "Local CMOS Clock".into())
    );

    assert_eq!(
        clock::parse_w32tm_status("The service has not been started. (0x80070426)", false),
        (false, String::new())
    );
}

#[test]
fn cf_html_wrap_and_strip_roundtrip() {
    let snippet = "<p><strong>Hello</strong> S²</p>";
    let wrapped = clipboard::wrap_cf_html(snippet);
    let text = String::from_utf8_lossy(&wrapped);
    assert!(text.starts_with("Version:0.9\r\nStartHTML:"));
    assert!(
        text.contains("<!--StartFragment--><p><strong>Hello</strong> S²</p><!--EndFragment-->")
    );
    assert_eq!(clipboard::strip_cf_html(&wrapped), snippet);
}

#[test]
fn bmp_header_wrap_and_strip_roundtrip() {
    // Minimal 1x1 24-bit BI_RGB BITMAPINFOHEADER (40 bytes) + 4 bytes pixel row
    let mut dib = vec![0u8; 44];
    dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize = 40
    dib[4..8].copy_from_slice(&1i32.to_le_bytes()); // biWidth = 1
    dib[8..12].copy_from_slice(&1i32.to_le_bytes()); // biHeight = 1
    dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes = 1
    dib[14..16].copy_from_slice(&24u16.to_le_bytes()); // biBitCount = 24
    dib[40..44].copy_from_slice(&[0x11, 0x22, 0x33, 0x00]);

    let bmp = clipboard::wrap_dib_as_bmp(&dib);
    assert_eq!(&bmp[0..2], b"BM");
    assert_eq!(u32::from_le_bytes([bmp[2], bmp[3], bmp[4], bmp[5]]), 58);
    assert_eq!(u32::from_le_bytes([bmp[10], bmp[11], bmp[12], bmp[13]]), 54);
    assert_eq!(clipboard::strip_bmp_file_header(&bmp), dib.as_slice());
    // Wrapping an already-wrapped BMP is idempotent
    assert_eq!(clipboard::wrap_dib_as_bmp(&bmp), bmp);
}

#[test]
fn file_uri_roundtrip() {
    let path = r"C:\Users\Example\My Pictures\shot 1.png";
    let uri = clipboard::path_to_file_uri(path);
    assert_eq!(uri, "file:///C:/Users/Example/My%20Pictures/shot%201.png");
    assert_eq!(clipboard::file_uri_to_path(&uri), path);
}

#[test]
fn wasapi_subformat_guids_and_extensible_detection() {
    // Verify exact KSDATAFORMAT_SUBTYPE GUID fields.
    assert_eq!(
        audio::wave::KSDATAFORMAT_SUBTYPE_PCM_GUID.data1,
        0x0000_0001
    );
    assert_eq!(audio::wave::KSDATAFORMAT_SUBTYPE_PCM_GUID.data2, 0x0000);
    assert_eq!(audio::wave::KSDATAFORMAT_SUBTYPE_PCM_GUID.data3, 0x0010);
    assert_eq!(
        audio::wave::KSDATAFORMAT_SUBTYPE_PCM_GUID.data4,
        [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]
    );
    assert_eq!(
        audio::wave::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data1,
        0x0000_0003
    );
    assert_eq!(
        audio::wave::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data2,
        0x0000
    );
    assert_eq!(
        audio::wave::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data3,
        0x0010
    );
    assert_eq!(
        audio::wave::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID.data4,
        [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]
    );

    // Plain WAVEFORMATEX tags
    assert_eq!(
        audio::wave::detect_sample_format(audio::wave::WAVE_FORMAT_IEEE_FLOAT_TAG, 32, None)
            .unwrap(),
        audio::wave::WasapiSampleFormat::Float32
    );
    assert_eq!(
        audio::wave::detect_sample_format(audio::wave::WAVE_FORMAT_PCM_TAG, 16, None).unwrap(),
        audio::wave::WasapiSampleFormat::Pcm16
    );
    assert_eq!(
        audio::wave::detect_sample_format(audio::wave::WAVE_FORMAT_PCM_TAG, 32, None).unwrap(),
        audio::wave::WasapiSampleFormat::Pcm32
    );
    assert!(audio::wave::detect_sample_format(audio::wave::WAVE_FORMAT_PCM_TAG, 24, None).is_err());

    // WAVEFORMATEXTENSIBLE SubFormat detection
    assert_eq!(
        audio::wave::detect_sample_format(
            audio::wave::WAVE_FORMAT_EXTENSIBLE_TAG,
            32,
            Some(audio::wave::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID)
        )
        .unwrap(),
        audio::wave::WasapiSampleFormat::Float32
    );
    assert_eq!(
        audio::wave::detect_sample_format(
            audio::wave::WAVE_FORMAT_EXTENSIBLE_TAG,
            16,
            Some(audio::wave::KSDATAFORMAT_SUBTYPE_PCM_GUID)
        )
        .unwrap(),
        audio::wave::WasapiSampleFormat::Pcm16
    );
    assert_eq!(
        audio::wave::detect_sample_format(
            audio::wave::WAVE_FORMAT_EXTENSIBLE_TAG,
            32,
            Some(audio::wave::KSDATAFORMAT_SUBTYPE_PCM_GUID)
        )
        .unwrap(),
        audio::wave::WasapiSampleFormat::Pcm32
    );
    assert!(
        audio::wave::detect_sample_format(audio::wave::WAVE_FORMAT_EXTENSIBLE_TAG, 32, None)
            .is_err()
    );
    assert!(
        audio::wave::detect_sample_format(
            audio::wave::WAVE_FORMAT_EXTENSIBLE_TAG,
            32,
            Some(GUID::from_u128(0xdeadbeef_0000_0000_0000_000000000000))
        )
        .is_err()
    );

    // Parse real WAVEFORMATEXTENSIBLE struct via pointer (7.1 8-ch 48kHz IEEE Float32)
    let ext = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: audio::wave::WAVE_FORMAT_EXTENSIBLE_TAG,
            nChannels: 8,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * 32,
            nBlockAlign: 32,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: 0x0000_063F,
        SubFormat: audio::wave::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID,
    };
    let (ch, sr, block_align, fmt) =
        audio::wave::parse_waveformat_ex(std::ptr::addr_of!(ext).cast::<WAVEFORMATEX>()).unwrap();
    assert_eq!(ch, 8);
    assert_eq!(sr, 48_000);
    assert_eq!(block_align, 32);
    assert_eq!(fmt, audio::wave::WasapiSampleFormat::Float32);
}

#[test]
fn wasapi_buffer_decoding_float32_pcm16_pcm32_and_silence() {
    // 1. IEEE Float32 (including NaN sanitization and clamping)
    let f32_input: [f32; 4] = [0.0, 0.5, -0.75, f32::NAN];
    let mut f32_bytes = Vec::new();
    for v in f32_input {
        f32_bytes.extend_from_slice(&v.to_ne_bytes());
    }
    let decoded_f32 = audio::wave::decode_wasapi_buffer(
        &f32_bytes,
        2,
        2,
        audio::wave::WasapiSampleFormat::Float32,
        false,
    );
    assert_eq!(decoded_f32, vec![0.0, 0.5, -0.75, 0.0]);

    // 2. PCM16 (`i16 as f32 / 32768.0`)
    let pcm16_input: [i16; 4] = [0, 16_384, -32_768, 32_767];
    let mut pcm16_bytes = Vec::new();
    for v in pcm16_input {
        pcm16_bytes.extend_from_slice(&v.to_ne_bytes());
    }
    let decoded_pcm16 = audio::wave::decode_wasapi_buffer(
        &pcm16_bytes,
        2,
        2,
        audio::wave::WasapiSampleFormat::Pcm16,
        false,
    );
    assert_eq!(decoded_pcm16.len(), 4);
    assert_eq!(decoded_pcm16[0], 0.0);
    assert!((decoded_pcm16[1] - 0.5).abs() < 1e-6);
    assert!((decoded_pcm16[2] - (-1.0)).abs() < 1e-6);
    assert!((decoded_pcm16[3] - (32_767.0 / 32_768.0)).abs() < 1e-6);

    // 3. PCM32 (`i32 as f32 / 2147483648.0`)
    let pcm32_input: [i32; 4] = [0, 1_073_741_824, i32::MIN, i32::MAX];
    let mut pcm32_bytes = Vec::new();
    for v in pcm32_input {
        pcm32_bytes.extend_from_slice(&v.to_ne_bytes());
    }
    let decoded_pcm32 = audio::wave::decode_wasapi_buffer(
        &pcm32_bytes,
        2,
        2,
        audio::wave::WasapiSampleFormat::Pcm32,
        false,
    );
    assert_eq!(decoded_pcm32.len(), 4);
    assert_eq!(decoded_pcm32[0], 0.0);
    assert!((decoded_pcm32[1] - 0.5).abs() < 1e-6);
    assert!((decoded_pcm32[2] - (-1.0)).abs() < 1e-6);
    assert!((decoded_pcm32[3] - 1.0).abs() < 1e-6);

    // 4. AUDCLNT_BUFFERFLAGS_SILENT emits exact `frames * channels` zeros ignoring buffer bytes
    let decoded_silent = audio::wave::decode_wasapi_buffer(
        &pcm16_bytes,
        3,
        2,
        audio::wave::WasapiSampleFormat::Pcm16,
        true,
    );
    assert_eq!(decoded_silent, vec![0.0_f32; 6]);
}

#[test]
fn wasapi_device_invalidated_hresult_detection() {
    assert!(audio::capture::is_wasapi_device_invalidated(
        AUDCLNT_E_DEVICE_INVALIDATED
    ));
    assert!(audio::capture::is_wasapi_device_invalidated(
        AUDCLNT_E_SERVICE_NOT_RUNNING
    ));
    assert!(audio::capture::is_wasapi_device_invalidated(
        AUDCLNT_E_RESOURCES_INVALIDATED
    ));
    assert!(audio::capture::is_wasapi_device_invalidated(
        AUDCLNT_E_ENDPOINT_CREATE_FAILED
    ));
    assert!(!audio::capture::is_wasapi_device_invalidated(HRESULT(0)));
}

#[test]
fn virtual_display_namespace_capabilities_and_read_report() {
    let caps = crate::meta::capabilities();
    let vd_desc = caps
        .iter()
        .find(|d| d.namespace == "system.display.virtual")
        .expect("system.display.virtual descriptor");
    assert_eq!(vd_desc.backend, "windows/wddm-idd");
    assert_eq!(vd_desc.access, NamespaceAccess::Ro);

    let synth = crate::display::WindowsVirtualDisplayStatus {
        backend: crate::display::VIRTUAL_DISPLAY_BACKEND,
        available: true,
        active: true,
        physical_monitors: 1,
        virtual_drivers: vec!["Parsec Virtual Display Adapter".into()],
        reason: None,
    };
    let report = build_virtual_display_read_report(&synth);
    assert_eq!(report.namespace, "system.display.virtual");
    assert_eq!(report.backend, "windows/wddm-idd");
    match report.value {
        NamespaceValue::Subtree { entries } => {
            assert_eq!(entries.get("active"), Some(&serde_json::json!(true)));
            assert_eq!(
                entries.get("demand_activated"),
                Some(&serde_json::json!(true))
            );
            assert_eq!(
                entries.get("physical_monitors"),
                Some(&serde_json::json!(1))
            );
            assert_eq!(
                entries.get("virtual_drivers"),
                Some(&serde_json::json!(["Parsec Virtual Display Adapter"]))
            );
            assert_eq!(
                entries.get("backend"),
                Some(&serde_json::json!("windows/wddm-idd"))
            );
        }
        other => panic!("expected Subtree, got {other:?}"),
    }

    let path = NamespacePath::parse("display.virtual").unwrap();
    let live = namespace_get(&path, None).expect("get display.virtual");
    assert_eq!(live.namespace, "system.display.virtual");
    let set_err = namespace_set(&path, &["on".into()], None, true).unwrap_err();
    assert!(matches!(set_err, S2Error::Query { .. }));
}

#[test]
fn system_name_get_dry_run_set_and_rfc1123_validation() {
    // 1. Advertised in capabilities
    let caps = crate::meta::capabilities();
    let desc = caps
        .iter()
        .find(|d| d.namespace == "system.host.name")
        .expect("system.host.name capability descriptor");
    assert_eq!(desc.backend, HOSTNAME_BACKEND);
    assert_eq!(desc.monikers, "hostname");
    assert_eq!(desc.access, NamespaceAccess::Rw);
    assert_eq!(desc.sensitivity, NamespaceSensitivity::Privileged);
    assert!(desc.elevation_required);

    // 2. Live read via `system.host.name` and `hostname` moniker
    let before = crate::host::read_hostname();
    assert!(!before.is_empty());
    for raw_path in ["system.host.name", "hostname"] {
        let path = NamespacePath::parse(raw_path).unwrap();
        assert_eq!(path.canonical, "system.host.name");
        let rep = crate::system_name::get_system_name_report();
        assert_eq!(rep.namespace, "system.host.name");
        assert_eq!(rep.kind, NamespaceKind::Property);
        assert_eq!(rep.access, NamespaceAccess::Rw);
        assert_eq!(rep.sensitivity, NamespaceSensitivity::Privileged);
        assert_eq!(rep.backend, HOSTNAME_BACKEND);
        assert_eq!(
            rep.value,
            NamespaceValue::String {
                value: before.clone()
            }
        );
    }

    // 3. Dry-run set plans cleanly with zero mutation and reboot notice
    let receipt = crate::system_name::set_system_name(
        &s2_engine::intent::HostName::parse(&["win-node-99".into()]).unwrap(),
        true,
    )
    .expect("dry-run set system.host.name");
    assert_eq!(receipt.namespace, "system.host.name");
    assert_eq!(receipt.verb, "set");
    assert!(receipt.dry_run);
    assert_eq!(receipt.outcome, "planned_dry_run");
    assert_eq!(receipt.backend, HOSTNAME_BACKEND);
    assert!(receipt.elevation_required);
    assert_eq!(receipt.current, Some(serde_json::json!("win-node-99")));
    assert_eq!(
        receipt.native_action.as_deref(),
        Some("SetComputerNameExW(ComputerNamePhysicalDnsHostname, \"win-node-99\")")
    );
    assert_eq!(
        receipt.inspect_cmd.as_deref(),
        Some("s2 get system.host.name")
    );
    assert!(
        receipt.message.to_ascii_lowercase().contains("reboot"),
        "expected reboot notice in message: {}",
        receipt.message
    );
    assert!(!receipt.message.contains("Koi"));
    // Hostname MUST remain unchanged after dry-run
    assert_eq!(crate::host::read_hostname(), before);

    // 4. RFC-1123 validation rejects invalid hostnames & extra args
    for bad in ["bad;rm -rf /", "-bad", "bad-", "a.b", ""] {
        let err = s2_engine::intent::HostName::parse(&[bad.into()])
            .expect_err(&format!("expected `{bad}` to be rejected"));
        assert!(matches!(err, S2Error::Query { .. }));
    }
    let multi_err = s2_engine::intent::HostName::parse(&["win".into(), "node".into()])
        .expect_err("multiple args must be rejected");
    assert!(matches!(multi_err, S2Error::Query { .. }));
}
