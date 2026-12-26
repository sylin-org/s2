use super::*;
use crate::{S2Engine, WatchSpec};
use crate::adapter::{FixtureAdapter, HostFacts};
use crate::fmp4::aac_lc_audio_specific_config;
use crate::linq_parser::{S2Command, parse_command_str, parse_pipeline_query_str};
use futures_util::StreamExt;
use s2_spec::{
    AdapterInfo, AudioDeviceRecord, CapabilityPolicy, DeviceExport, DeviceRecord,
    DisplayMonitorRecord, MemoryPool, MetricSample, MutationReceipt, PolicyPosture, PolicyVerb,
    ProcessRecord, ServiceRecord, ServiceVerb, SocketBinding, StorageVolume, TrustRing,
};
use std::sync::atomic::AtomicUsize;

fn make_ppm_p6(w: u32, h: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for _ in 0..(w * h) {
        out.push(r);
        out.push(g);
        out.push(b);
    }
    out
}

fn has_mp4_box(data: &[u8], fourcc: &[u8; 4]) -> bool {
    data.windows(4).any(|w| w == fourcc)
}

struct MockVideoEncoder {
    width: u32,
    height: u32,
    encode_calls: Arc<AtomicUsize>,
    forced_keyframes: Arc<AtomicUsize>,
    last_first_byte: Arc<Mutex<Option<u8>>>,
}

impl VideoEncoderSession for MockVideoEncoder {
    fn encoder_name(&self) -> &'static str {
        "mock/h264"
    }

    fn track_config(&self) -> H264TrackConfig {
        H264TrackConfig {
            width: self.width,
            height: self.height,
            timescale: 90_000,
            // Minimal valid-shaped SPS & PPS NAL payloads (NAL types 7 and 8)
            sps: vec![0x67, 0x42, 0xC0, 0x1E, 0xD9, 0x00, 0xA0, 0x47, 0xFE, 0x88],
            pps: vec![0x68, 0xCE, 0x38, 0x80],
        }
    }

    fn encode_rgb(
        &mut self,
        rgb: &[u8],
        _width: u32,
        _height: u32,
        duration_90k: u32,
        force_keyframe: bool,
    ) -> Result<Option<EncodedVideoChunk>, S2Error> {
        let n = self.encode_calls.fetch_add(1, Ordering::SeqCst);
        if force_keyframe {
            self.forced_keyframes.fetch_add(1, Ordering::SeqCst);
        }
        let first = rgb.first().copied().unwrap_or(0);
        *self
            .last_first_byte
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(first);
        let is_kf = force_keyframe || n == 0;
        // Length-prefixed AVCC IDR (0x65) or non-IDR (0x41) NAL carrying the first pixel byte as marker
        let nal_type = if is_kf { 0x65 } else { 0x41 };
        let avcc = vec![0, 0, 0, 4, nal_type, first, (n & 0xFF) as u8, 0x88];
        Ok(Some(EncodedVideoChunk {
            avcc,
            is_keyframe: is_kf,
            duration_90k,
        }))
    }
}

struct MockAudioEncoder {
    sample_rate: u32,
    channels: u16,
    encode_calls: Arc<AtomicUsize>,
}

impl AudioEncoderSession for MockAudioEncoder {
    fn encoder_name(&self) -> &'static str {
        "mock/aac"
    }

    fn track_config(&self) -> AacTrackConfig {
        AacTrackConfig {
            sample_rate: self.sample_rate,
            channels: self.channels,
            audio_specific_config: aac_lc_audio_specific_config(
                self.sample_rate,
                self.channels,
            )
            .to_vec(),
        }
    }

    fn encode_pcm(
        &mut self,
        interleaved_f32: &[f32],
        _gain: f32,
    ) -> Result<Vec<EncodedAudioChunk>, S2Error> {
        self.encode_calls.fetch_add(1, Ordering::SeqCst);
        let frames = (interleaved_f32.len() / usize::from(self.channels.max(1))).max(1) as u32;
        Ok(vec![EncodedAudioChunk {
            data: vec![0x21, 0x10, 0x04, 0x60, 0x8C, 0x1C],
            sample_count: frames,
        }])
    }
}

struct MockMediaAdapter {
    h264_opens: Arc<AtomicUsize>,
    aac_opens: Arc<AtomicUsize>,
    video_encode_calls: Arc<AtomicUsize>,
    forced_keyframes: Arc<AtomicUsize>,
    last_first_byte: Arc<Mutex<Option<u8>>>,
    last_encode_opts: Arc<Mutex<Option<VideoEncodeOptions>>>,
    audio_encode_calls: Arc<AtomicUsize>,
}

impl MockMediaAdapter {
    fn new() -> Self {
        Self {
            h264_opens: Arc::new(AtomicUsize::new(0)),
            aac_opens: Arc::new(AtomicUsize::new(0)),
            video_encode_calls: Arc::new(AtomicUsize::new(0)),
            forced_keyframes: Arc::new(AtomicUsize::new(0)),
            last_first_byte: Arc::new(Mutex::new(None)),
            last_encode_opts: Arc::new(Mutex::new(None)),
            audio_encode_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl PlatformAdapter for MockMediaAdapter {
    fn info(&self) -> AdapterInfo {
        FixtureAdapter.info()
    }
    fn host_facts(&self) -> Result<HostFacts, S2Error> {
        FixtureAdapter.host_facts()
    }
    fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
        FixtureAdapter.memory_pools()
    }
    fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
        FixtureAdapter.storage_volumes()
    }
    fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
        FixtureAdapter.devices()
    }
    fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
        FixtureAdapter.services(point_key)
    }
    fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
        FixtureAdapter.processes()
    }
    fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
        FixtureAdapter.sockets()
    }
    fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
        FixtureAdapter.metrics()
    }
    fn service_verb(
        &self,
        id: &str,
        verb: ServiceVerb,
        dry_run: bool,
    ) -> Result<MutationReceipt, S2Error> {
        FixtureAdapter.service_verb(id, verb, dry_run)
    }
    fn namespace_audio_devices(&self) -> Result<Vec<AudioDeviceRecord>, S2Error> {
        FixtureAdapter.namespace_audio_devices()
    }
    fn namespace_display_monitors(&self) -> Result<Vec<DisplayMonitorRecord>, S2Error> {
        FixtureAdapter.namespace_display_monitors()
    }
    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(crate::dsp::AudioCaptureInfo, JoinHandle<()>), S2Error> {
        FixtureAdapter.start_audio_capture(device_key, direction, tx, stop)
    }
    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        FixtureAdapter.capture_display_screenshot(monitor_key, opts)
    }
    fn media_codecs(&self) -> Vec<String> {
        vec![
            "rust/wav".into(),
            "rust/fmp4-muxer".into(),
            "mock/h264".into(),
            "mock/aac".into(),
        ]
    }
    fn open_h264_encoder(
        &self,
        width: u32,
        height: u32,
        _fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        self.h264_opens.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockVideoEncoder {
            width,
            height,
            encode_calls: Arc::clone(&self.video_encode_calls),
            forced_keyframes: Arc::clone(&self.forced_keyframes),
            last_first_byte: Arc::clone(&self.last_first_byte),
        }))
    }
    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        *self
            .last_encode_opts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(opts);
        self.open_h264_encoder(opts.width, opts.height, opts.fps)
    }
    fn open_aac_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        self.aac_opens.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockAudioEncoder {
            sample_rate,
            channels,
            encode_calls: Arc::clone(&self.audio_encode_calls),
        }))
    }
}

#[test]
fn slot_compatibility_validator_enforces_all_sink_rules() {
    let audio_src = PipelineSource::Audio {
        device_key: None,
        direction: AudioDirection::Playback,
        gain: 1.0,
        channels: None,
    };
    let mic_src = PipelineSource::Audio {
        device_key: None,
        direction: AudioDirection::Recording,
        gain: 0.8,
        channels: None,
    };
    let img_src = PipelineSource::FileImage {
        path: "./cover.jpg".into(),
        width: Some(1280),
        mode: DisplayColorMode::Rgb,
    };
    let screen_src = PipelineSource::ScreenCapture {
        monitor_key: None,
        width: Some(1280),
        mode: DisplayColorMode::Rgb,
        interval: default_pipeline_video_interval(),
        motion_filter: None,
    };

    // 1. `audio as png` -> rejected with hints
    let err = validate_pipeline_slots(&PipelineSpec {
        sources: vec![audio_src.clone()],
        output: S2OutputFormat::ImagePng,
        take: None,
        within: None,
        hw: HardwareAccel::Auto,
        bitrate_kbps: None,
    })
    .unwrap_err();
    match err {
        S2Error::Parse { message, hint } => {
            assert!(message.contains("image/png"), "msg={message}");
            assert!(message.contains("1 Audio"), "msg={message}");
            assert!(hint.contains("as wav"), "hint={hint}");
        }
        other => panic!("expected Parse error, got {other:?}"),
    }

    // 2. 2 images into `mp4` -> rejected with slot conflict
    let err = validate_pipeline_slots(&PipelineSpec {
        sources: vec![img_src.clone(), screen_src.clone()],
        output: S2OutputFormat::VideoMp4,
        take: None,
        within: None,
        hw: HardwareAccel::Auto,
        bitrate_kbps: None,
    })
    .unwrap_err();
    match err {
        S2Error::Parse { message, .. } => {
            assert!(message.contains("slot conflict"), "msg={message}");
            assert!(message.contains("2 Image"), "msg={message}");
        }
        other => panic!("expected Parse error, got {other:?}"),
    }

    // 3. 2 audios into `wav` and `mp4` -> ACCEPTED for auto-mix!
    assert!(
        validate_pipeline_slots(&PipelineSpec {
            sources: vec![audio_src.clone(), mic_src.clone()],
            output: S2OutputFormat::AudioWav,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        })
        .is_ok()
    );
    assert!(
        validate_pipeline_slots(&PipelineSpec {
            sources: vec![audio_src.clone(), mic_src.clone()],
            output: S2OutputFormat::VideoMp4,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        })
        .is_ok()
    );

    // 4. Image + 2 audios into `mp4` -> ACCEPTED!
    assert!(
        validate_pipeline_slots(&PipelineSpec {
            sources: vec![screen_src.clone(), audio_src.clone(), mic_src.clone()],
            output: S2OutputFormat::VideoMp4,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        })
        .is_ok()
    );

    // 5. Image into `wav` -> REJECTED!
    assert!(
        validate_pipeline_slots(&PipelineSpec {
            sources: vec![screen_src],
            output: S2OutputFormat::AudioWav,
            take: None,
            within: None,
            hw: HardwareAccel::Auto,
            bitrate_kbps: None,
        })
        .is_err()
    );

    // 6. Image + audio into `mjpeg` -> REJECTED with `as mp4` hint!
    let err = validate_pipeline_slots(&PipelineSpec {
        sources: vec![img_src, audio_src],
        output: S2OutputFormat::Wire(WireFormat::MultipartMixedReplace),
        take: None,
        within: None,
        hw: HardwareAccel::Auto,
        bitrate_kbps: None,
    })
    .unwrap_err();
    match err {
        S2Error::Parse { hint, .. } => assert!(hint.contains("as mp4"), "hint={hint}"),
        other => panic!("expected Parse error, got {other:?}"),
    }
}

#[test]
fn multi_track_pipeline_parser_and_policy_targets() {
    // 1. Reactive file + audio playback with gain -> MP4
    let cmd = parse_command_str("watch '.\\cover.jpg' width=1280 + audio/playback gain=0.7 as mp4")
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
    assert_eq!(targets, vec!["system.file.read", "system.audio.spectrum"]);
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

    // 2. `and` track combinator: `watch screen.capture and audio as mp4`
    let cmd = parse_command_str("watch screen.capture and audio as mp4").unwrap();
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

    // 3. `watch audio as wav`
    let cmd = parse_command_str("watch audio as wav").unwrap();
    let spec = match cmd {
        S2Command::Watch(w) => w.pipeline.expect("pipeline spec"),
        other => panic!("expected Watch, got {other:?}"),
    };
    assert_eq!(spec.output, S2OutputFormat::AudioWav);
    assert_eq!(spec.sources.len(), 1);

    // 4. `watch audio/mic gain=0.8 as mp3`
    let cmd = parse_command_str("watch audio/mic gain=0.8 as mp3").unwrap();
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
    assert_eq!(spec.policy_targets(), vec!["system.audio.devices.recording"]);

    // 5. 3-track composition: screen + playback + mic -> mp4
    let cmd = parse_command_str(
        "watch screen.capture/mon-1 width=1280 every 30hz + audio/playback gain=0.5 + audio/mic as mp4",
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
            "system.display.capture/mon-1",
            "system.audio.spectrum",
            "system.audio.devices.recording",
        ]
    );

    // 6. `watch audio as png` fails pre-flight slot check!
    assert!(parse_command_str("watch audio as png").is_err());

    // 7. Web helper `parse_pipeline_query_str` handles flat query options
    let web_spec = parse_pipeline_query_str(
        "screen.capture + audio/playback",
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
async fn media_pipeline_hub_shares_single_wav_encoder_and_cleans_up() {
    let engine = S2Engine::new(Arc::new(FixtureAdapter));
    assert_eq!(engine.active_tap_summary().total, 0);

    let spec = PipelineSpec {
        sources: vec![PipelineSource::Audio {
            device_key: None,
            direction: AudioDirection::Playback,
            gain: 0.8,
            channels: None,
        }],
        output: S2OutputFormat::AudioWav,
        take: None,
        within: None,
        hw: HardwareAccel::Auto,
        bitrate_kbps: None,
    };

    let mut sub1 = engine.subscribe_media_pipeline(spec.clone()).unwrap();
    assert_eq!(sub1.shared_subscriber_count(), 1);
    assert_eq!(sub1.mime, "audio/wav");
    assert_eq!(sub1.encoder, "rust/wav");
    assert_eq!(sub1.init_segment.len(), 44);
    assert_eq!(&sub1.init_segment[0..4], b"RIFF");
    assert_eq!(&sub1.init_segment[8..12], b"WAVE");

    let mut sub2 = engine.subscribe_media_pipeline(spec).unwrap();
    assert_eq!(sub1.shared_subscriber_count(), 2);
    assert_eq!(sub2.shared_subscriber_count(), 2);
    assert_eq!(sub2.init_segment.as_ref(), sub1.init_segment.as_ref());
    assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 1);
    assert_eq!(engine.active_tap_summary().media_pipelines, 1);

    // Both subscribers receive live PCM16LE audio chunks from the single shared worker
    let chunk1 = tokio::time::timeout(Duration::from_secs(2), sub1.rx.recv())
        .await
        .expect("sub1 recv timeout")
        .expect("sub1 broadcast")
        .as_ref()
        .clone()
        .unwrap();
    let chunk2 = tokio::time::timeout(Duration::from_secs(2), sub2.rx.recv())
        .await
        .expect("sub2 recv timeout")
        .expect("sub2 broadcast")
        .as_ref()
        .clone()
        .unwrap();
    assert!(!chunk1.bytes.is_empty());
    assert!(!chunk2.bytes.is_empty());
    assert_eq!(chunk1.mime, "audio/wav");

    drop(sub1);
    assert_eq!(sub2.shared_subscriber_count(), 1);
    drop(sub2);
    assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
}

#[tokio::test]
async fn reactive_file_ppm_plus_audio_mp4_emits_fmp4_reacts_to_disk_edit_and_forces_keyframe() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "s2-pipeline-test-{}",
        now_epoch_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();
    let ppm_path = tmp_dir.join("cover.ppm");
    fs::write(&ppm_path, make_ppm_p6(8, 8, 0x10, 0x20, 0x30)).unwrap();

    let adapter = Arc::new(MockMediaAdapter::new());
    let h264_opens = Arc::clone(&adapter.h264_opens);
    let aac_opens = Arc::clone(&adapter.aac_opens);
    let forced_kfs = Arc::clone(&adapter.forced_keyframes);
    let last_px = Arc::clone(&adapter.last_first_byte);
    let engine = S2Engine::new(adapter);

    let spec = PipelineSpec {
        sources: vec![
            PipelineSource::FileImage {
                path: ppm_path.to_string_lossy().into_owned(),
                width: None,
                mode: DisplayColorMode::Rgb,
            },
            PipelineSource::Audio {
                device_key: None,
                direction: AudioDirection::Playback,
                gain: 1.0,
                channels: None,
            },
        ],
        output: S2OutputFormat::VideoMp4,
        take: None,
        within: None,
        hw: HardwareAccel::Auto,
        bitrate_kbps: None,
    };

    let mut sub1 = engine.subscribe_media_pipeline(spec.clone()).unwrap();
    assert_eq!(sub1.mime, "video/mp4");
    assert_eq!(sub1.encoder, "mock/h264+mock/aac");
    // Valid fMP4 init segment contains `ftyp` and `moov`
    assert!(has_mp4_box(&sub1.init_segment, b"ftyp"));
    assert!(has_mp4_box(&sub1.init_segment, b"moov"));

    // Collect fragments until we see both a keyframe video fragment and an audio fragment
    let mut saw_video = false;
    let mut saw_audio = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !(saw_video && saw_audio) && tokio::time::Instant::now() < deadline {
        if let Ok(Ok(res)) =
            tokio::time::timeout(Duration::from_millis(500), sub1.rx.recv()).await
        {
            let chunk = res.as_ref().clone().unwrap();
            assert!(has_mp4_box(&chunk.bytes, b"moof"));
            assert!(has_mp4_box(&chunk.bytes, b"mdat"));
            if chunk.is_keyframe {
                saw_video = true;
            } else {
                saw_audio = true;
            }
        }
    }
    assert!(saw_video, "expected initial video moof+mdat fragment");
    assert!(saw_audio, "expected live audio moof+mdat fragment");
    assert_eq!(
        *last_px
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        Some(0x10)
    );

    // Late-joining Subscriber #2 taps the EXACT SAME encoder instance & triggers `force_keyframe`!
    let kf_before_join = forced_kfs.load(Ordering::SeqCst);
    let mut sub2 = engine.subscribe_media_pipeline(spec).unwrap();
    assert_eq!(sub1.shared_subscriber_count(), 2);
    assert_eq!(sub2.shared_subscriber_count(), 2);
    assert_eq!(h264_opens.load(Ordering::SeqCst), 1);
    assert_eq!(aac_opens.load(Ordering::SeqCst), 1);
    assert_eq!(sub2.init_segment.as_ref(), sub1.init_segment.as_ref());

    // Subscriber #2 must promptly receive a forced IDR keyframe fragment
    let mut sub2_got_kf = false;
    let kf_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !sub2_got_kf && tokio::time::Instant::now() < kf_deadline {
        if let Ok(Ok(res)) =
            tokio::time::timeout(Duration::from_millis(300), sub2.rx.recv()).await
        {
            let chunk = res.as_ref().clone().unwrap();
            if chunk.is_keyframe && has_mp4_box(&chunk.bytes, b"moof") {
                sub2_got_kf = true;
            }
        }
    }
    assert!(sub2_got_kf, "late joiner must receive forced keyframe");
    assert!(forced_kfs.load(Ordering::SeqCst) > kf_before_join);

    // Modify `cover.ppm` on disk (different dimensions & color -> guaranteed metadata change)
    tokio::time::sleep(Duration::from_millis(50)).await;
    fs::write(&ppm_path, make_ppm_p6(10, 8, 0xEE, 0x11, 0x22)).unwrap();

    let mut saw_updated_pixel = false;
    let edit_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !saw_updated_pixel && tokio::time::Instant::now() < edit_deadline {
        if let Ok(Ok(res)) =
            tokio::time::timeout(Duration::from_millis(300), sub1.rx.recv()).await
        {
            let chunk = res.as_ref().clone().unwrap();
            if chunk.is_keyframe
                && *last_px
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    == Some(0xEE)
            {
                saw_updated_pixel = true;
            }
        }
    }
    assert!(
        saw_updated_pixel,
        "modifying cover.ppm on disk must trigger reactive re-decode + fresh IDR fragment"
    );

    drop(sub1);
    drop(sub2);
    assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn file_image_stream_reacts_to_file_write_and_stops_on_drop() {
    use std::sync::atomic::Ordering;
    let dir = std::env::temp_dir().join(format!(
        "s2-native-image-{}-{}",
        std::process::id(),
        now_epoch_ms()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("frame.ppm");
    fs::write(&path, make_ppm_p6(8, 8, 0, 0, 0)).unwrap();
    let initial = IMAGE_WATCHERS.load(Ordering::SeqCst);
    let mut frames = stream_file_image_raw(
        Arc::new(FixtureAdapter),
        path.to_string_lossy().into_owned(),
        None,
        DisplayColorMode::Rgb,
        false,
        None,
        Some(Duration::from_secs(4)),
    );
    assert_eq!(IMAGE_WATCHERS.load(Ordering::SeqCst), initial);
    assert_eq!(frames.next().await.unwrap().unwrap().frame.width, 8);
    assert_eq!(IMAGE_WATCHERS.load(Ordering::SeqCst), initial + 1);
    fs::write(&path, make_ppm_p6(12, 8, 255, 255, 255)).unwrap();
    assert_eq!(frames.next().await.unwrap().unwrap().frame.width, 12);
    let temp = dir.join("next.ppm");
    fs::write(&temp, make_ppm_p6(16, 8, 0, 0, 0)).unwrap();
    fs::rename(temp, &path).unwrap();
    assert_eq!(frames.next().await.unwrap().unwrap().frame.width, 16);
    drop(frames);
    assert_eq!(IMAGE_WATCHERS.load(Ordering::SeqCst), initial);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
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

fn make_pcm16_wav(sample_rate: u32, channels: u16, samples_i16: &[i16]) -> Vec<u8> {
    let mut buf = wav_streaming_header(sample_rate, channels);
    for &s in samples_i16 {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    crate::fmp4::patch_wav_header_sizes(&mut buf);
    buf
}

fn make_extensible_float32_wav(sample_rate: u32, channels: u16, samples_f32: &[f32]) -> Vec<u8> {
    let block_align = channels * 4;
    let byte_rate = sample_rate * u32::from(block_align);
    let data_len = (samples_f32.len() * 4) as u32;
    let riff_size = 4 + (8 + 40) + (8 + data_len);

    let mut buf = Vec::with_capacity((riff_size + 8) as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");

    // WAVE_FORMAT_EXTENSIBLE fmt chunk (40 bytes)
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&0xFFFEu16.to_le_bytes()); // format_tag
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&block_align.to_le_bytes());
    buf.extend_from_slice(&32u16.to_le_bytes()); // bits_per_sample
    buf.extend_from_slice(&22u16.to_le_bytes()); // cbSize
    buf.extend_from_slice(&32u16.to_le_bytes()); // validBitsPerSample
    buf.extend_from_slice(&0x3u32.to_le_bytes()); // channel mask
    buf.extend_from_slice(&KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);

    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples_f32 {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    buf
}

#[test]
fn pure_rust_wav_reader_round_trip_finite_loop_and_extensible() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "s2-wav-reader-test-{}",
        now_epoch_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();

    // 1. 48 kHz stereo PCM16 WAV (2400 frames = 50ms -> 3 chunks of ~20ms: 960, 960, 480)
    let wav_path = tmp_dir.join("tone.wav");
    let total_frames = 2_400usize;
    let mut pcm16 = Vec::with_capacity(total_frames * 2);
    for i in 0..total_frames {
        let l: i16 = if i % 2 == 0 { 16_384 } else { -16_384 };
        let r: i16 = 8_192;
        pcm16.push(l);
        pcm16.push(r);
    }
    fs::write(&wav_path, make_pcm16_wav(48_000, 2, &pcm16)).unwrap();

    let path_str = wav_path.to_string_lossy().into_owned();
    let probe = probe_wav_file(&path_str).unwrap();
    assert!(!probe.has_video);
    assert!(probe.has_audio);
    assert_eq!(probe.sample_rate_hz, Some(48_000));
    assert_eq!(probe.channels, Some(2));
    assert_eq!(probe.backend, "rust/wav-reader");

    // Finite read -> verify exact float values and clean EndOfStream
    let mut reader = open_wav_media_reader(MediaFileOpenOptions {
        path: path_str.clone(),
        want_video: false,
        want_audio: true,
        target_width: None,
        color_mode: DisplayColorMode::Rgb,
        loop_media: false,
    })
    .unwrap();

    let mut collected = Vec::new();
    let mut chunk_count = 0usize;
    loop {
        match reader.next_packet().unwrap() {
            MediaFilePacket::AudioChunk(c) => {
                assert_eq!(c.sample_rate_hz, 48_000);
                assert_eq!(c.native_channels, 2);
                collected.extend(c.samples);
                chunk_count += 1;
            }
            MediaFilePacket::EndOfStream => break,
            MediaFilePacket::VideoFrame { .. } => panic!("WAV should not emit VideoFrame"),
        }
    }
    assert_eq!(chunk_count, 3);
    assert_eq!(collected.len(), total_frames * 2);
    assert!((collected[0] - 0.5).abs() < 1e-4, "left[0]={}", collected[0]);
    assert!((collected[1] - 0.25).abs() < 1e-4, "right[0]={}", collected[1]);
    assert!((collected[2] + 0.5).abs() < 1e-4, "left[1]={}", collected[2]);

    // Looping read -> wraps cleanly past total_frames without returning EndOfStream
    let mut loop_reader = open_wav_media_reader(MediaFileOpenOptions {
        path: path_str,
        want_video: false,
        want_audio: true,
        target_width: None,
        color_mode: DisplayColorMode::Rgb,
        loop_media: true,
    })
    .unwrap();
    let mut loop_samples = 0usize;
    let mut wrapped_first_sample = None;
    for idx in 0..4 {
        match loop_reader.next_packet().unwrap() {
            MediaFilePacket::AudioChunk(c) => {
                if idx == 3 {
                    wrapped_first_sample = Some(c.samples[0]);
                }
                loop_samples += c.samples.len();
            }
            other => panic!("expected AudioChunk on loop iteration {idx}, got {other:?}"),
        }
    }
    assert!(loop_samples > total_frames * 2);
    assert!((wrapped_first_sample.unwrap() - 0.5).abs() < 1e-4);

    // 2. WAVE_FORMAT_EXTENSIBLE IEEE Float32 WAV
    let ext_path = tmp_dir.join("float_ext.wav");
    fs::write(
        &ext_path,
        make_extensible_float32_wav(44_100, 2, &[0.75, -0.25, 0.5, -0.5]),
    )
    .unwrap();
    let ext_str = ext_path.to_string_lossy().into_owned();
    let ext_probe = probe_wav_file(&ext_str).unwrap();
    assert_eq!(ext_probe.sample_rate_hz, Some(44_100));
    assert_eq!(ext_probe.channels, Some(2));
    let mut ext_reader = open_wav_media_reader(MediaFileOpenOptions {
        path: ext_str,
        want_video: false,
        want_audio: true,
        target_width: None,
        color_mode: DisplayColorMode::Rgb,
        loop_media: false,
    })
    .unwrap();
    match ext_reader.next_packet().unwrap() {
        MediaFilePacket::AudioChunk(c) => {
            assert_eq!(c.samples, vec![0.75, -0.25, 0.5, -0.5]);
        }
        other => panic!("expected AudioChunk, got {other:?}"),
    }
    assert!(matches!(
        ext_reader.next_packet().unwrap(),
        MediaFilePacket::EndOfStream
    ));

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

    // 1. `watch '.\clip.mkv' as mp4` (auto-binds {visual, audio})
    let s1 = parse_pipe("watch '.\\clip.mkv' as mp4");
    assert_eq!(s1.output, S2OutputFormat::VideoMp4);
    assert_eq!(s1.sources.len(), 1);
    assert_eq!(s1.sources[0].signal_set(), SignalSet::AV);
    assert_eq!(s1.policy_targets(), vec!["system.file.read"]);

    // 2. `watch '.\clip.mkv' as mp3` & `as wav` (auto-projects audio)
    let s2_mp3 = parse_pipe("watch '.\\clip.mkv' as mp3");
    assert_eq!(s2_mp3.output, S2OutputFormat::AudioMp3);
    assert_eq!(s2_mp3.sources[0].signal_set(), SignalSet::AV);
    let s2_wav = parse_pipe("watch '.\\clip.mkv' as wav");
    assert_eq!(s2_wav.output, S2OutputFormat::AudioWav);

    // 3. `watch '.\clip.mkv' as mjpeg` (auto-projects video)
    let s3 = parse_pipe("watch '.\\clip.mkv' as mjpeg");
    assert_eq!(
        s3.output,
        S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
    );
    assert_eq!(s3.sources[0].signal_set(), SignalSet::AV);

    // 4. `watch '.\clip.mkv' + audio/mic gain=0.8 as mp4` (voiceover mix)
    let s4 = parse_pipe("watch '.\\clip.mkv' + audio/mic gain=0.8 as mp4");
    assert_eq!(s4.sources.len(), 2);
    assert_eq!(s4.sources[0].signal_set(), SignalSet::AV);
    assert_eq!(s4.sources[1].signal_set(), SignalSet::AUDIO);
    assert_eq!(
        s4.policy_targets(),
        vec!["system.file.read", "system.audio.devices.recording"]
    );

    // 5. `watch '.\clip.mkv' audio=off + audio/playback as mp4` (audio replace)
    let s5 = parse_pipe("watch '.\\clip.mkv' audio=off + audio/playback as mp4");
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

    // 7. `watch screen.capture width=1280 hw=on bitrate=4M + audio/playback as mp4`
    let s7 = parse_pipe(
        "watch screen.capture width=1280 hw=on bitrate=4M + audio/playback as mp4",
    );
    assert_eq!(s7.hw, HardwareAccel::On);
    assert_eq!(s7.bitrate_kbps, Some(4_000));
    assert_eq!(s7.sources.len(), 2);

    // Bitrate suffixes & flexible clause placement (`every` / `take` / `within` after `+ audio` or `as mp4`)
    let s7b = parse_pipe(
        "watch screen.capture + audio/playback every 60hz as mp4 hw=off bitrate=2.5M take 5 within 10s",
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
    assert!(parse_command_str("watch screen.capture as mp3").is_err());
    assert!(parse_command_str("watch '.\\clip.mkv' + '.\\other.mkv' as mp4").is_err());
    assert!(parse_command_str("watch '.\\song.wav' as mjpeg").is_err());
    assert!(parse_command_str("watch '.\\clip.mkv' video=off audio=off as mp4").is_err());
    assert!(parse_command_str("watch '.\\clip.mkv' + audio/mic as mjpeg").is_err());
}

#[tokio::test]
async fn media_pipeline_hub_file_wav_to_wav_and_ppm_plus_wav_to_mp4_finish_cleanly() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "s2-file-media-hub-test-{}",
        now_epoch_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();

    let wav_path = tmp_dir.join("song.wav");
    let ppm_path = tmp_dir.join("cover.ppm");
    // 48 kHz stereo, 1920 frames (40ms -> 2 chunks)
    let samples: Vec<i16> = (0..(1_920 * 2))
        .map(|i| if i % 2 == 0 { 12_000 } else { -12_000 })
        .collect();
    fs::write(&wav_path, make_pcm16_wav(48_000, 2, &samples)).unwrap();
    fs::write(&ppm_path, make_ppm_p6(8, 8, 0x44, 0x55, 0x66)).unwrap();

    let wav_str = wav_path.to_string_lossy().into_owned();
    let ppm_str = ppm_path.to_string_lossy().into_owned();

    // Part 1: `watch '<temp.wav>' as wav`
    {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        let cmd = parse_command_str(&format!("watch '{wav_str}' as wav")).unwrap();
        let spec = match cmd {
            S2Command::Watch(w) => w.pipeline.expect("wav pipeline"),
            other => panic!("expected Watch, got {other:?}"),
        };
        assert!(spec.is_finite());

        let mut sub = engine.subscribe_media_pipeline(spec).unwrap();
        assert_eq!(sub.mime, "audio/wav");
        assert_eq!(sub.encoder, "rust/wav");
        assert_eq!(&sub.init_segment[0..4], b"RIFF");
        assert_eq!(&sub.init_segment[8..12], b"WAVE");

        let mut total_pcm_bytes = 0usize;
        let mut got_closed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(500), sub.rx.recv()).await {
                Ok(Ok(res)) => {
                    let chunk = res.as_ref().clone().unwrap();
                    total_pcm_bytes += chunk.bytes.len();
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    got_closed = true;
                    break;
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Err(_) => break,
            }
        }
        assert!(got_closed, "finite wav pipeline must terminate cleanly on EOS");
        assert_eq!(total_pcm_bytes, samples.len() * 2);

        drop(sub);
        assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
    }

    // Part 2: `watch '<temp.ppm>' + '<temp.wav>' as mp4` with `hw=on bitrate=4M`
    {
        let adapter = Arc::new(MockMediaAdapter::new());
        let last_opts = Arc::clone(&adapter.last_encode_opts);
        let engine = S2Engine::new(adapter);

        let cmd = parse_command_str(&format!(
            "watch '{ppm_str}' + '{wav_str}' hw=on bitrate=4M as mp4"
        ))
        .unwrap();
        let spec = match cmd {
            S2Command::Watch(w) => w.pipeline.expect("mp4 pipeline"),
            other => panic!("expected Watch, got {other:?}"),
        };
        assert!(spec.is_finite());
        assert_eq!(spec.hw, HardwareAccel::On);
        assert_eq!(spec.bitrate_kbps, Some(4_000));

        let mut sub = engine.subscribe_media_pipeline(spec).unwrap();
        assert_eq!(sub.mime, "video/mp4");
        assert_eq!(sub.encoder, "mock/h264+mock/aac");
        assert!(has_mp4_box(&sub.init_segment, b"ftyp"));
        assert!(has_mp4_box(&sub.init_segment, b"moov"));

        let opts = last_opts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .expect("VideoEncodeOptions must be passed to open_h264_encoder_with_options");
        assert_eq!(opts.hw, HardwareAccel::On);
        assert_eq!(opts.bitrate_kbps, Some(4_000));
        assert_eq!(opts.width, 8);
        assert_eq!(opts.height, 8);

        let mut saw_video = false;
        let mut saw_audio = false;
        let mut got_closed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(500), sub.rx.recv()).await {
                Ok(Ok(res)) => {
                    let chunk = res.as_ref().clone().unwrap();
                    assert!(has_mp4_box(&chunk.bytes, b"moof"));
                    assert!(has_mp4_box(&chunk.bytes, b"mdat"));
                    if chunk.is_keyframe {
                        saw_video = true;
                    } else {
                        saw_audio = true;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    got_closed = true;
                    break;
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Err(_) => break,
            }
        }
        assert!(saw_video, "expected video moof+mdat fragment");
        assert!(saw_audio, "expected audio moof+mdat fragment");
        assert!(got_closed, "finite ppm+wav mp4 pipeline must terminate cleanly on EOS");

        drop(sub);
        assert_eq!(engine.media_pipeline_hub().active_pipeline_count(), 0);
    }

    let _ = fs::remove_dir_all(&tmp_dir);
}
