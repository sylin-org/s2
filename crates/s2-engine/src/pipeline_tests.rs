//! End-to-end parser, policy and watch integration with s2-media.
use crate::*;
use futures_util::StreamExt;
use s2_spec::{
    AudioChannelLayout, AudioDirection, CapabilityPolicy, DisplayColorMode, PolicyPosture,
    PolicyVerb, TrustRing,
};
use std::{fs, sync::Arc, time::Duration};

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
    let cmd =
        parse_command_str("watch '.\\cover.jpg' width=1280 + playback.samples gain=0.7 as mp4")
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
    assert_eq!(
        targets,
        vec!["system.file.read", "system.audio.playback.samples"]
    );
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
        let mesh_denied = targets.iter().any(|t| {
            policy
                .check(t, PolicyVerb::Stream, TrustRing::Mesh, false)
                .is_err()
        });
        assert!(
            mesh_denied,
            "Mesh caller must be denied file-backed pipeline"
        );
        let lan_denied = targets.iter().any(|t| {
            policy
                .check(t, PolicyVerb::Stream, TrustRing::Lan, false)
                .is_err()
        });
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
    assert!(matches!(
        spec.sources[0],
        PipelineSource::ScreenCapture { .. }
    ));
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
    assert_eq!(
        spec.policy_targets(),
        vec!["system.audio.recording.samples"]
    );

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
        PipelineSource::ScreenCapture {
            width, interval, ..
        } => {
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
    let tmp_dir = crate::test_support::unique_path("file-mjpeg-test");
    fs::create_dir_all(&tmp_dir).unwrap();
    let ppm_path = tmp_dir.join("poster.ppm");
    fs::write(&ppm_path, make_ppm_p6(8, 8, 0x00, 0x00, 0x00)).unwrap();

    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    let spec = WatchSpec::for_pipeline(PipelineSpec {
        passes: Vec::new(),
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
    for (spec, voiceover) in [(&s4, true), (&s5, false)] {
        let graph = spec.to_graph().unwrap();
        let has_mix = graph
            .nodes
            .iter()
            .any(|n| matches!(n, graph::Node::Pass(graph::PassNode::Mix { .. })));
        assert_eq!(has_mix, voiceover);
        let sink = graph
            .nodes
            .iter()
            .position(|n| matches!(n, graph::Node::Sink(_)))
            .unwrap();
        for port in ["audio", "video"] {
            assert_eq!(
                graph
                    .edges
                    .iter()
                    .filter(|e| e.to.node == sink && e.to.port == port)
                    .count(),
                1
            );
        }
    }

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
    let s7 =
        parse_pipe("watch display.capture width=1280 hw=on bitrate=4M + playback.samples as mp4");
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

#[tokio::test]
async fn graph_sidechain_authorization_precedes_acquisition_and_sharing() {
    use graph::{MediaGraph, Node, PassNode, PortKind, SinkNode, SourceNode};

    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    let mut policy = CapabilityPolicy::default();
    let playback = "system.audio.playback.samples";
    let mic = "system.audio.recording.samples";
    for (key, limit) in [(playback, TrustRing::Mesh), (mic, TrustRing::Local)] {
        policy.overrides.entry(key.into()).or_default().stream = Some(limit);
    }
    engine.set_policy(policy);
    let remote = engine.for_caller(TrustRing::Mesh, true);
    let mut graph = MediaGraph::default();
    let live = |direction| {
        Node::Source(SourceNode::LiveAudio {
            device_key: None,
            direction,
            channels: None,
        })
    };
    let main = graph.add(live(AudioDirection::Playback));
    let control = graph.add(live(AudioDirection::Recording));
    let meter = graph.add(Node::Pass(PassNode::Meter {
        threshold_db: -40.0,
        sustained: Duration::from_millis(20),
    }));
    let duck = graph.add(Node::Pass(PassNode::Duck {
        floor_db: -20.0,
        attack: Duration::from_millis(10),
        release: Duration::from_millis(30),
    }));
    let out = graph.add(Node::Sink(SinkNode::Wav));
    graph.connect(main, duck, PortKind::Audio);
    graph.connect(control, meter, PortKind::Audio);
    graph.connect(meter, duck, PortKind::Control);
    graph.connect(duck, out, PortKind::Audio);
    let denied = || {
        assert!(matches!(
            remote.subscribe_media_graph(&graph),
            Err(S2Error::PolicyDenied(d)) if d.namespace == mic
        ))
    };
    denied();
    assert_eq!(engine.active_tap_summary().total, 0);
    let mut sub = engine.subscribe_media_graph(&graph).unwrap();
    let second = engine.subscribe_media_graph(&graph).unwrap();
    denied();
    assert_eq!(sub.shared_subscriber_count(), 2);
    assert_eq!(engine.active_tap_summary().media_pipelines, 1);
    let rows = engine.media_inventory();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].subscriber_count, 2);
    let chunk = tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!chunk.as_ref().as_ref().unwrap().bytes.is_empty());
    drop(second);
    let remaining = engine.media_inventory();
    assert_eq!(remaining[0].id, rows[0].id);
    assert_eq!(remaining[0].subscriber_count, 1);
    engine.set_policy(engine.policy());
    assert!(matches!(
        sub.rx.recv().await,
        Err(tokio::sync::broadcast::error::RecvError::Closed)
    ));
    drop(sub);
    assert!(engine.media_inventory().is_empty());
    assert_eq!(engine.active_tap_summary().total, 0);
}

fn parsed_pipeline(cmd: &str) -> PipelineSpec {
    let S2Command::Watch(w) = parse_command_str(cmd).unwrap_or_else(|err| panic!("{cmd}: {err}"))
    else {
        panic!("expected watch")
    };
    w.pipeline.expect("expected graph")
}

#[test]
fn media_pass_shell_grammar_and_http_lower_to_the_same_graph() {
    use graph::{Node, PacketRule, PassNode};
    for (expr, mixed) in [
        ("clip.mkv + playback.samples as mp4", false),
        ("clip.mkv + recording.samples override as mp4", false),
        ("clip.mkv + playback.samples mix as mp4", true),
        ("playback.samples + recording.samples mix as wav", true),
    ] {
        let graph = parsed_pipeline(&format!("watch {expr}"))
            .to_graph()
            .unwrap();
        assert_eq!(
            graph
                .nodes
                .iter()
                .any(|n| matches!(n, Node::Pass(PassNode::Mix { .. }))),
            mixed
        );
        assert_eq!(
            graph,
            parse_pipeline_query_str(expr, "")
                .unwrap()
                .pipeline
                .unwrap()
                .to_graph()
                .unwrap()
        );
    }
    let duck = parsed_pipeline("watch playback.samples duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db as wav").to_graph().unwrap();
    let http = parse_pipeline_query_str(
        "playback.samples",
        "duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db as wav",
    )
    .unwrap();
    assert_eq!(http.pipeline.unwrap().to_graph().unwrap(), duck);
    assert!(duck.nodes.contains(&Node::Pass(PassNode::Meter {
        threshold_db: -28.0,
        sustained: Duration::from_millis(80)
    })));
    assert!(duck.nodes.contains(&Node::Pass(PassNode::Duck {
        floor_db: -14.0,
        attack: Duration::from_millis(10),
        release: Duration::from_millis(250),
    })));
    for suffix in ["", " postroll 3s"] {
        let graph = parsed_pipeline(&format!(
            "watch display.capture preroll 5s when motion gt 0.15{suffix} as mp4"
        ))
        .to_graph()
        .unwrap();
        assert!(graph.nodes.iter().any(|n| matches!(n,
            Node::Pass(PassNode::PreRoll { pre_roll, post_roll, max_buffered, rule: Some(PacketRule::MotionAbove(0.15)), .. })
            if *pre_roll == Duration::from_secs(5) && *post_roll == Duration::from_secs(if suffix.is_empty() {2} else {3}) && *max_buffered > 0)));
    }
    for cmd in [
        "watch playback.samples mix as wav",
        "watch playback.samples duck by recording.samples where rms_db gt NaN as wav",
        "watch playback.samples duck by recording.active=true floor 2db as wav",
        "watch playback.samples gate by session.locked=false as wav",
        "watch display.capture gate by session.locked=unknown as mjpeg",
        "watch display.capture preroll 0s when motion gt 0.2 as mp4",
        "watch display.capture preroll 2s when motion gt 1.5 as mp4",
        "watch display.capture duck by recording.samples as mp4",
        "watch display.capture preroll 5s when motion gt 0.1 gate by session.locked=false as mp4",
    ] {
        assert!(parse_command_str(cmd).is_err(), "{cmd}");
    }
}

#[tokio::test]
async fn media_pass_authorizes_sidechains_and_scopes_inventory_before_counts() {
    let engine = Arc::new(S2Engine::isolated(Arc::new(FixtureAdapter)));
    let mut policy = CapabilityPolicy::default();
    for key in ["system.display.capture", "system.audio.playback.samples"] {
        policy.overrides.entry(key.into()).or_default().stream = Some(TrustRing::Mesh);
    }
    let inventory = "system.media.pipeline.inventory";
    policy.overrides.entry(inventory.into()).or_default().read = Some(TrustRing::Mesh);
    engine.set_policy(policy);
    let mesh = engine.for_caller(TrustRing::Mesh, true);
    for (cmd, target) in [
        (
            "watch playback.samples duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db as wav",
            "system.audio.recording.samples",
        ),
        (
            "watch display.capture width=160 gate by session.locked=false as mjpeg",
            "system.session.locked",
        ),
        (
            "watch playback.samples duck by recording.active=true floor -12db as wav",
            "system.audio.recording.active",
        ),
    ] {
        let spec = parsed_pipeline(cmd);
        let denied = mesh.subscribe_media_pipeline(spec.clone());
        assert!(
            matches!(denied, Err(S2Error::PolicyDenied(d)) if d.namespace == target),
            "{cmd}"
        );
        assert_eq!(engine.active_tap_summary().total, 0);
        let mut sub = engine.subscribe_media_pipeline(spec).unwrap();
        let chunk = tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(!chunk.as_ref().as_ref().unwrap().bytes.is_empty());
        sub.report_lag(3);
        let S2Response::QueryResult { rows, .. } = engine.execute_str(
            "media.pipeline.inventory where subscriber_count gt 0 select id,sink_format,node_count,dropped_frames,duck_gain_db,subscriber_count"
        ).unwrap() else { panic!() };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["subscriber_count"], 1);
        assert_eq!(rows[0]["dropped_frames"], 3);
        assert!(rows[0]["node_count"].as_u64().unwrap() >= 4);
        assert!(!rows[0].to_string().contains(target));
        if target.ends_with("active") {
            assert!(rows[0]["duck_gain_db"].as_f64().unwrap() < 0.0);
            assert_eq!(engine.active_tap_summary().audio_taps, 1);
        }
        assert!(matches!(
            mesh.execute_str("media.pipeline.inventory count").unwrap(),
            S2Response::ScalarCount { count: 0, .. }
        ));
        let S2Command::Watch(w) =
            parse_command_str("watch media.pipeline.inventory take 1 within 2s").unwrap()
        else {
            panic!()
        };
        let event = engine.watch(w).next().await.unwrap().unwrap();
        assert_eq!(event.row["id"], rows[0]["id"]);
        drop(sub);
        assert_eq!(engine.active_tap_summary().total, 0);
    }
}

#[tokio::test]
async fn media_pass_session_gate_suppresses_frames_even_after_keyframe_request() {
    let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
    let pipeline = parsed_pipeline(
        "watch display.capture width=160 gate by session.locked=true within 120ms as mjpeg",
    );
    let mut sub = engine.subscribe_media_pipeline(pipeline).unwrap();
    sub.request_keyframe();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), sub.rx.recv())
            .await
            .unwrap(),
        Err(tokio::sync::broadcast::error::RecvError::Closed)
    ));
}
