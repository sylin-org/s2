//! End-to-end parser, policy and watch integration with s2-media.
use crate::*;
use futures_util::StreamExt;
use s2_spec::{AudioChannelLayout,AudioDirection,CapabilityPolicy,DisplayColorMode,PolicyPosture,PolicyVerb,TrustRing};
use std::{fs,sync::Arc,time::Duration};
use crate::adapter::now_epoch_ms;

fn make_ppm_p6(w: u32, h: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for _ in 0..(w * h) {
        out.push(r);
        out.push(g);
        out.push(b);
    }
    out
}

#[test]
fn multi_track_pipeline_parser_and_policy_targets() {
    // 1. Reactive file + audio playback with gain -> MP4
    let cmd = parse_command_str("watch '.\\cover.jpg' width=1280 + playback.samples gain=0.7 as mp4")
        .unwrap();
    let spec = match cmd {
        S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(spec.output, S2OutputFormat::VideoMp4);
    assert_eq!(spec.sources.len(), 2);
    assert_eq!(
        spec.sources[0],
        PipelineSource::FileImage {
            path: ".\\cover.jpg".into(),
            width: Some(1280),
            mode: DisplayColorMode::Rgb,
        }
    );
    assert_eq!(
        spec.sources[1],
        PipelineSource::Audio {
            device_key: None,
            direction: AudioDirection::Playback,
            gain: 0.7,
            channels: None,
        }
    );

    // Policy targets MUST include `system.file.read` (locked to TrustRing::Local!)
    let targets = spec.policy_targets();
    assert_eq!(targets, vec!["system.file.read", "system.audio.playback.samples"]);
    for posture in [PolicyPosture::TrustedMesh, PolicyPosture::OpenLanRead] {
        let policy = CapabilityPolicy::for_posture(posture);
        // Local caller allowed on every target
        for t in &targets {
            assert!(
                policy
                    .check(t, PolicyVerb::Stream, TrustRing::Local, false)
                    .is_ok(),
                "Local should be allowed on {t}"
            );
        }
        // Remote Mesh / Lan callers MUST be denied because of `system.file.read`!
        let mesh_denied = targets
            .iter()
            .any(|t| policy.check(t, PolicyVerb::Stream, TrustRing::Mesh, false).is_err());
        assert!(mesh_denied, "Mesh caller must be denied file-backed pipeline");
        let lan_denied = targets
            .iter()
            .any(|t| policy.check(t, PolicyVerb::Stream, TrustRing::Lan, false).is_err());
        assert!(lan_denied, "Lan caller must be denied file-backed pipeline");
    }

    // 2. `and` track combinator: `watch display.capture and playback.samples as mp4`
    let cmd = parse_command_str("watch display.capture and playback.samples as mp4").unwrap();
    let spec = match cmd {
        S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(spec.output, S2OutputFormat::VideoMp4);
    assert_eq!(spec.sources.len(), 2);
    assert!(matches!(spec.sources[0], PipelineSource::ScreenCapture { .. }));
    assert!(matches!(
        spec.sources[1],
        PipelineSource::Audio {
            direction: AudioDirection::Playback,
            ..
        }
    ));

    // 3. `watch playback.samples as wav`
    let cmd = parse_command_str("watch playback.samples as wav").unwrap();
    let spec = match cmd {
        S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(spec.output, S2OutputFormat::AudioWav);
    assert_eq!(spec.sources.len(), 1);

    // 4. `watch recording.samples gain=0.8 as mp3`
    let cmd = parse_command_str("watch recording.samples gain=0.8 as mp3").unwrap();
    let spec = match cmd {
        S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(spec.output, S2OutputFormat::AudioMp3);
    assert_eq!(
        spec.sources[0],
        PipelineSource::Audio {
            device_key: None,
            direction: AudioDirection::Recording,
            gain: 0.8,
            channels: None,
        }
    );
    assert_eq!(spec.policy_targets(), vec!["system.audio.recording.samples"]);

    // 5. 3-track composition: screen + playback + mic -> mp4
    let cmd = parse_command_str(
        "watch display/mon-1.capture width=1280 every 30hz + playback.samples gain=0.5 + recording.samples as mp4",
    )
    .unwrap();
    let spec = match cmd {
        S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(spec.sources.len(), 3);
    assert_eq!(
        spec.policy_targets(),
        vec![
            "system.display/mon-1.capture",
            "system.audio.playback.samples",
            "system.audio.recording.samples",
        ]
    );

    // 6. `watch audio as png` fails pre-flight slot check!
    assert!(parse_command_str("watch audio as png").is_err());

    // 7. Web helper `parse_pipeline_query_str` handles flat query options
    let web_spec = parse_pipeline_query_str(
        "display.capture + playback.samples",
        "width=1280 every 30hz gain=0.7 as mp4",
    )
    .unwrap();
    let p = web_spec.pipeline.expect("pipeline");
    assert_eq!(p.output, S2OutputFormat::VideoMp4);
    assert_eq!(p.sources.len(), 2);
    match &p.sources[0] {
        PipelineSource::ScreenCapture { width, interval, .. } => {
            assert_eq!(*width, Some(1280));
            assert_eq!(*interval, Duration::from_micros(33_333));
        }
        other => panic!("expected ScreenCapture, got {other:?}"),
    }
    match &p.sources[1] {
        PipelineSource::Audio { gain, .. } => assert!((*gain - 0.7).abs() < 1e-5),
        other => panic!("expected Audio, got {other:?}"),
    }
}

#[tokio::test]
async fn reactive_file_image_mjpeg_stream_emits_on_start_and_disk_change() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "s2-file-mjpeg-test-{}",
        now_epoch_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();
    let ppm_path = tmp_dir.join("poster.ppm");
    fs::write(&ppm_path, make_ppm_p6(8, 8, 0x00, 0x00, 0x00)).unwrap();

    let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));
    let spec = WatchSpec::for_pipeline(PipelineSpec {
        sources: vec![PipelineSource::FileImage {
            path: ppm_path.to_string_lossy().into_owned(),
            width: None,
            mode: DisplayColorMode::Rgb,
        }],
        output: S2OutputFormat::Wire(WireFormat::MultipartMixedReplace),
        take: Some(2),
        within: Some(Duration::from_secs(3)),
        hw: HardwareAccel::Auto,
        bitrate_kbps: None,
    });

    let mut stream = engine.subscribe_display_raw(spec);
    let first = stream.next().await.expect("first frame").unwrap();
    assert_eq!(first.frame.width, 8);
    assert_eq!(first.frame.dominant_color, "#000000");

    tokio::time::sleep(Duration::from_millis(50)).await;
    fs::write(&ppm_path, make_ppm_p6(10, 8, 0xFF, 0xFF, 0xFF)).unwrap();

    let second = stream.next().await.expect("updated frame").unwrap();
    assert_eq!(second.frame.width, 10);
    assert_eq!(second.frame.dominant_color, "#ffffff");

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn bundled_file_media_parser_slot_checker_hw_bitrate_and_policy() {
    let parse_pipe = |cmd: &str| -> PipelineSpec {
        match parse_command_str(cmd).unwrap_or_else(|e| panic!("failed `{cmd}`: {e}")) {
            S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
            other => panic!("expected Watch for `{cmd}`, got {other:?}"),
        }
    };

    // 1. `watch '.\clipboard.mkv' as mp4` (auto-binds {visual, audio})
    let s1 = parse_pipe("watch '.\\clipboard.mkv' as mp4");
    assert_eq!(s1.output, S2OutputFormat::VideoMp4);
    assert_eq!(s1.sources.len(), 1);
    assert_eq!(s1.sources[0].signal_set(), SignalSet::AV);
    assert_eq!(s1.policy_targets(), vec!["system.file.read"]);

    // 2. `watch '.\clipboard.mkv' as mp3` & `as wav` (auto-projects audio)
    let s2_mp3 = parse_pipe("watch '.\\clipboard.mkv' as mp3");
    assert_eq!(s2_mp3.output, S2OutputFormat::AudioMp3);
    assert_eq!(s2_mp3.sources[0].signal_set(), SignalSet::AV);
    let s2_wav = parse_pipe("watch '.\\clipboard.mkv' as wav");
    assert_eq!(s2_wav.output, S2OutputFormat::AudioWav);

    // 3. `watch '.\clipboard.mkv' as mjpeg` (auto-projects video)
    let s3 = parse_pipe("watch '.\\clipboard.mkv' as mjpeg");
    assert_eq!(
        s3.output,
        S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
    );
    assert_eq!(s3.sources[0].signal_set(), SignalSet::AV);

    // 4. `watch '.\clipboard.mkv' + recording.samples gain=0.8 as mp4` (voiceover mix)
    let s4 = parse_pipe("watch '.\\clipboard.mkv' + recording.samples gain=0.8 as mp4");
    assert_eq!(s4.sources.len(), 2);
    assert_eq!(s4.sources[0].signal_set(), SignalSet::AV);
    assert_eq!(s4.sources[1].signal_set(), SignalSet::AUDIO);
    assert_eq!(
        s4.policy_targets(),
        vec!["system.file.read", "system.audio.recording.samples"]
    );

    // 5. `watch '.\clipboard.mkv' audio=off + playback.samples as mp4` (audio replace)
    let s5 = parse_pipe("watch '.\\clipboard.mkv' audio=off + playback.samples as mp4");
    assert_eq!(s5.sources.len(), 2);
    match &s5.sources[0] {
        PipelineSource::FileMedia {
            video_enabled,
            audio_enabled,
            ..
        } => {
            assert!(*video_enabled);
            assert!(!*audio_enabled);
        }
        other => panic!("expected FileMedia, got {other:?}"),
    }
    assert_eq!(s5.sources[0].signal_set(), SignalSet::IMAGE);
    assert_eq!(s5.sources[1].signal_set(), SignalSet::AUDIO);

    // 6. `watch '.\cover.jpg' + '.\song.wav' as mp4` (image + audio file)
    let s6 = parse_pipe("watch '.\\cover.jpg' + '.\\song.wav' as mp4");
    assert_eq!(s6.sources.len(), 2);
    assert!(matches!(s6.sources[0], PipelineSource::FileImage { .. }));
    match &s6.sources[1] {
        PipelineSource::FileMedia {
            video_enabled,
            audio_enabled,
            signals,
            ..
        } => {
            assert!(!*video_enabled);
            assert!(*audio_enabled);
            assert_eq!(*signals, SignalSet::AUDIO);
        }
        other => panic!("expected FileMedia audio, got {other:?}"),
    }
    assert_eq!(s6.policy_targets(), vec!["system.file.read"]);

    // 7. `watch display.capture width=1280 hw=on bitrate=4M + playback.samples as mp4`
    let s7 = parse_pipe(
        "watch display.capture width=1280 hw=on bitrate=4M + playback.samples as mp4",
    );
    assert_eq!(s7.hw, HardwareAccel::On);
    assert_eq!(s7.bitrate_kbps, Some(4_000));
    assert_eq!(s7.sources.len(), 2);

    // Bitrate suffixes & flexible clause placement (`every` / `take` / `within` after `+ audio` or `as mp4`)
    let s7b = parse_pipe(
        "watch display.capture + playback.samples every 60hz as mp4 hw=off bitrate=2.5M take 5 within 10s",
    );
    assert_eq!(s7b.hw, HardwareAccel::Off);
    assert_eq!(s7b.bitrate_kbps, Some(2_500));
    assert_eq!(s7b.take, Some(5));
    assert_eq!(s7b.within, Some(Duration::from_secs(10)));
    match &s7b.sources[0] {
        PipelineSource::ScreenCapture { interval, .. } => {
            assert_eq!(*interval, Duration::from_micros(16_667));
        }
        other => panic!("expected ScreenCapture, got {other:?}"),
    }

    let s7c = parse_pipe("watch '.\\song.wav' loop=true gain=0.6 channels=mono as wav");
    match &s7c.sources[0] {
        PipelineSource::FileMedia {
            loop_media,
            gain,
            channels,
            ..
        } => {
            assert!(*loop_media);
            assert!((*gain - 0.6).abs() < 1e-5);
            assert_eq!(*channels, Some(AudioChannelLayout::Mono));
        }
        other => panic!("expected FileMedia, got {other:?}"),
    }

    // 8. Policy check: `FileMedia` always includes `system.file.read` (Local-only!)
    let policy = CapabilityPolicy::for_posture(PolicyPosture::TrustedMesh);
    for target in s1.policy_targets() {
        assert!(
            policy
                .check(&target, PolicyVerb::Stream, TrustRing::Local, false)
                .is_ok()
        );
        assert!(
            policy
                .check(&target, PolicyVerb::Stream, TrustRing::Mesh, false)
                .is_err()
        );
    }

    // 9. Reject invalid combinations cleanly
    assert!(parse_command_str("watch display.capture as mp3").is_err());
    assert!(parse_command_str("watch '.\\clipboard.mkv' + '.\\other.mkv' as mp4").is_err());
    assert!(parse_command_str("watch '.\\song.wav' as mjpeg").is_err());
    assert!(parse_command_str("watch '.\\clipboard.mkv' video=off audio=off as mp4").is_err());
    assert!(parse_command_str("watch '.\\clipboard.mkv' + recording.samples as mjpeg").is_err());
}
