use super::*;

#[allow(clippy::too_many_lines)]
pub(super) fn start_file_media_mp4_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    force_keyframe: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let mime = S2OutputFormat::VideoMp4.as_mime();
    let live_audio_sources = extract_audio_sources(spec);

    let visual_idx = spec.sources.iter().position(|s| s.signal_set().has_visual());
    let visual_src = visual_idx.map(|i| spec.sources[i].clone());

    let extra_file_audio: Vec<FileAudioSourceSpec> = spec
        .sources
        .iter()
        .enumerate()
        .filter(|(idx, _)| Some(*idx) != visual_idx)
        .filter_map(|(_, src)| match src {
            PipelineSource::FileMedia {
                path,
                audio_enabled,
                gain,
                channels,
                loop_media,
                signals,
                ..
            } if *audio_enabled && signals.has_audio() => Some(FileAudioSourceSpec {
                path: normalize_file_path(path),
                gain: *gain,
                channels: *channels,
                loop_media: *loop_media,
            }),
            _ => None,
        })
        .collect();

    // Case A: Visual source is a bundled `FileMedia` container (e.g. `clip.mkv`, `clip.mp4`).
    if let Some(PipelineSource::FileMedia {
        path,
        width,
        mode,
        video_enabled,
        audio_enabled,
        gain,
        channels,
        loop_media,
        signals,
    }) = visual_src
    {
        let norm_path = normalize_file_path(&path);
        let probe = adapter.probe_media_file(&norm_path)?;
        let want_video = video_enabled && probe.has_video;
        let want_audio = audio_enabled && signals.has_audio() && probe.has_audio;
        if !want_video && !want_audio && extra_file_audio.is_empty() && live_audio_sources.is_empty()
        {
            return Err(S2Error::Adapter(format!(
                "media file `{norm_path}` contains no usable video or audio streams"
            )));
        }

        let mut primary_reader = adapter.open_media_file(MediaFileOpenOptions {
            path: norm_path.clone(),
            want_video,
            want_audio,
            target_width: width,
            color_mode: mode,
            loop_media,
        })?;
        let active_probe = primary_reader.probe().clone();

        let mut encoder_parts: Vec<String> = Vec::new();
        let mut video_enc: Option<Box<dyn VideoEncoderSession>> = None;
        let mut video_cfg: Option<H264TrackConfig> = None;
        let mut primed_video_chunk: Option<EncodedVideoChunk> = None;
        let mut queued_first_video: Option<(RawDisplayImage, u64)> = None;
        let mut early_audio: VecDeque<RawAudioChunk> = VecDeque::new();
        let mut default_dur_90k: u32 = 3_000;

        if want_video {
            let mut first_video: Option<(RawDisplayImage, u64)> = None;
            loop {
                match primary_reader.next_packet()? {
                    MediaFilePacket::VideoFrame { image, pts_ms } => {
                        first_video = Some((prepare_image_rgb(&image, width, mode, true), pts_ms));
                        break;
                    }
                    MediaFilePacket::AudioChunk(c) => {
                        if want_audio {
                            early_audio.push_back(c);
                        }
                    }
                    MediaFilePacket::EndOfStream => break,
                }
            }

            if let Some((img, pts_ms)) = first_video {
                let fps = active_probe.fps.unwrap_or(30.0).round().clamp(1.0, 240.0) as u32;
                default_dur_90k = (90_000u32 / fps.max(1)).max(1);
                let mut enc = adapter.open_h264_encoder_with_options(VideoEncodeOptions {
                    width: img.width,
                    height: img.height,
                    fps,
                    bitrate_kbps: spec.bitrate_kbps,
                    hw: spec.hw,
                })?;
                encoder_parts.push(enc.encoder_name().to_owned());
                let mut cfg = enc.track_config();
                if cfg.sps.is_empty() || cfg.pps.is_empty() {
                    if let Some(chunk) =
                        enc.encode_rgb(&img.rgb, img.width, img.height, default_dur_90k, true)?
                    {
                        primed_video_chunk = Some(chunk);
                    }
                    cfg = enc.track_config();
                } else {
                    queued_first_video = Some((img, pts_ms));
                }
                video_cfg = Some(cfg);
                video_enc = Some(enc);
            }
        }

        let has_any_audio = want_audio || !extra_file_audio.is_empty() || !live_audio_sources.is_empty();
        let mut audio_enc: Option<Box<dyn AudioEncoderSession>> = None;
        let mut audio_cfg: Option<AacTrackConfig> = None;
        let mut aux_mixer: Option<AuxAudioMixer> = None;

        if has_any_audio {
            let explicit_ch = channels
                .and_then(AudioChannelLayout::channel_count)
                .or_else(|| {
                    extra_file_audio
                        .iter()
                        .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
                })
                .or_else(|| {
                    live_audio_sources
                        .iter()
                        .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
                });

            let (sample_rate_hz, native_ch) = if want_audio {
                (
                    active_probe.sample_rate_hz.unwrap_or(48_000).max(8_000),
                    usize::from(active_probe.channels.unwrap_or(2).max(1)),
                )
            } else if let Some(first_extra) = extra_file_audio.first() {
                let p = adapter.probe_media_file(&first_extra.path)?;
                (
                    p.sample_rate_hz.unwrap_or(48_000).max(8_000),
                    usize::from(p.channels.unwrap_or(2).max(1)),
                )
            } else {
                // Live audio only replacing container audio
                (48_000, 2)
            };

            let aux = AuxAudioMixer::open(
                adapter,
                audio_hub,
                &extra_file_audio,
                &live_audio_sources,
                sample_rate_hz,
                explicit_ch.unwrap_or(native_ch).clamp(1, 8) as u16,
            )?;
            let eff_rate = if !want_audio && extra_file_audio.is_empty() {
                aux.live_taps
                    .first()
                    .map_or(sample_rate_hz, |t| t.sub.info.sample_rate_hz.max(8_000))
            } else {
                aux.sample_rate_hz
            };
            let eff_ch = if !want_audio && extra_file_audio.is_empty() && explicit_ch.is_none() {
                aux.live_taps
                    .first()
                    .map_or(aux.target_channels, |t| {
                        u16::from(t.sub.info.native_channels.clamp(1, 8))
                    })
            } else {
                aux.target_channels
            };
            let mut aux = aux;
            aux.sample_rate_hz = eff_rate;
            aux.target_channels = eff_ch;

            let enc = adapter.open_aac_encoder(eff_rate, eff_ch)?;
            encoder_parts.push(enc.encoder_name().to_owned());
            audio_cfg = Some(enc.track_config());
            audio_enc = Some(enc);
            aux_mixer = Some(aux);
        }

        let mut muxer = Fmp4Muxer::new(video_cfg, audio_cfg)
            .map_err(|e| S2Error::Adapter(format!("failed to initialize fMP4 muxer: {e}")))?;
        let init_segment = muxer.init_segment();
        let encoder = if encoder_parts.is_empty() {
            "rust/fmp4-muxer".to_owned()
        } else {
            encoder_parts.join("+")
        };
        let enc_label = encoder.clone();
        let audio_only_stream = video_enc.is_none();

        let join = std::thread::Builder::new()
            .name("s2-pipeline-file-mp4".to_owned())
            .spawn(move || {
                let mut seq = 0u64;
                let mut last_pts_ms: Option<u64> = None;

                if let Some(chunk) = primed_video_chunk.take() {
                    match emit_fmp4_video_chunk(
                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                    ) {
                        Ok(true) => {}
                        Ok(false) => return,
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                if let (Some((img, pts_ms)), Some(v_enc)) =
                    (queued_first_video.take(), video_enc.as_mut())
                {
                    last_pts_ms = Some(pts_ms);
                    match v_enc.encode_rgb(&img.rgb, img.width, img.height, default_dur_90k, true) {
                        Ok(Some(chunk)) => {
                            match emit_fmp4_video_chunk(
                                &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                            ) {
                                Ok(true) => {}
                                Ok(false) => return,
                                Err(err) => {
                                    tx.send_err(err);
                                    return;
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                // Drain any early audio chunks captured while waiting for the first video frame.
                while let Some(c) = early_audio.pop_front() {
                    if let (Some(aux), Some(a_enc)) = (aux_mixer.as_mut(), audio_enc.as_mut()) {
                        let pcm = aux.mix_primary(&c, gain);
                        match a_enc.encode_pcm(&pcm, 1.0) {
                            Ok(frames) => {
                                match emit_fmp4_audio_frames(
                                    &mut muxer,
                                    frames,
                                    audio_only_stream,
                                    &mut seq,
                                    mime,
                                    &enc_label,
                                    &tx,
                                    &stop,
                                ) {
                                    Ok(true) => {}
                                    Ok(false) => return,
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }
                }

                while !stop.load(Ordering::Relaxed) {
                    match primary_reader.next_packet() {
                        Ok(MediaFilePacket::VideoFrame { image, pts_ms }) => {
                            if let Some(v_enc) = video_enc.as_mut() {
                                let dur_90k = last_pts_ms
                                    .and_then(|prev| pts_ms.checked_sub(prev))
                                    .filter(|&d| d > 0)
                                    .map(|ms| (ms.saturating_mul(90)).clamp(300, 900_000) as u32)
                                    .unwrap_or(default_dur_90k);
                                last_pts_ms = Some(pts_ms);
                                let prepped = prepare_image_rgb(&image, width, mode, true);
                                let want_kf = force_keyframe.swap(false, Ordering::AcqRel);
                                match v_enc.encode_rgb(
                                    &prepped.rgb,
                                    prepped.width,
                                    prepped.height,
                                    dur_90k,
                                    want_kf,
                                ) {
                                    Ok(Some(chunk)) => {
                                        match emit_fmp4_video_chunk(
                                            &mut muxer, chunk, &mut seq, mime, &enc_label, &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }

                            // If container audio is disabled (`audio=off`) and live audio is replacing it,
                            // drain ready live PCM chunks alongside video frames.
                            if !want_audio
                                && let (Some(aux), Some(a_enc)) =
                                    (aux_mixer.as_mut(), audio_enc.as_mut())
                            {
                                while let Some(pcm) = aux.drain_live_or_secondary_chunk() {
                                    match a_enc.encode_pcm(&pcm, 1.0) {
                                        Ok(frames) => {
                                            match emit_fmp4_audio_frames(
                                                &mut muxer,
                                                frames,
                                                false,
                                                &mut seq,
                                                mime,
                                                &enc_label,
                                                &tx,
                                                &stop,
                                            ) {
                                                Ok(true) => {}
                                                Ok(false) => return,
                                                Err(err) => {
                                                    tx.send_err(err);
                                                    return;
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                        Ok(MediaFilePacket::AudioChunk(chunk)) => {
                            if let (Some(aux), Some(a_enc)) =
                                (aux_mixer.as_mut(), audio_enc.as_mut())
                            {
                                let pcm = aux.mix_primary(&chunk, gain);
                                match a_enc.encode_pcm(&pcm, 1.0) {
                                    Ok(frames) => {
                                        match emit_fmp4_audio_frames(
                                            &mut muxer,
                                            frames,
                                            audio_only_stream,
                                            &mut seq,
                                            mime,
                                            &enc_label,
                                            &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }
                        }
                        Ok(MediaFilePacket::EndOfStream) => break,
                        Err(err) => {
                            tx.send_err(err);
                            return;
                        }
                    }
                }

                // Flush video encoder on EOS
                if let Some(v_enc) = video_enc.as_mut()
                    && let Ok(flushed) = v_enc.flush()
                {
                    for chunk in flushed {
                        if !matches!(
                            emit_fmp4_video_chunk(
                                &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                            ),
                            Ok(true)
                        ) {
                            return;
                        }
                    }
                }

                // If live audio tracks exist after finite file EOS, keep streaming live audio.
                if !stop.load(Ordering::Relaxed)
                    && aux_mixer.as_ref().is_some_and(AuxAudioMixer::has_live_taps)
                    && let (Some(aux), Some(mut a_enc)) = (aux_mixer.take(), audio_enc.take())
                    && let Some(mut live_mixer) = aux.into_live_mixer()
                {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        while !stop.load(Ordering::Relaxed) {
                            match tokio::time::timeout(
                                Duration::from_millis(50),
                                live_mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = live_mixer.mix_primary_chunk(&chunk);
                                    match a_enc.encode_pcm(&pcm, eff_gain) {
                                        Ok(frames) => {
                                            if !matches!(
                                                emit_fmp4_audio_frames(
                                                    &mut muxer,
                                                    frames,
                                                    audio_only_stream,
                                                    &mut seq,
                                                    mime,
                                                    &enc_label,
                                                    &tx,
                                                    &stop,
                                                ),
                                                Ok(true)
                                            ) {
                                                break;
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => continue,
                            }
                        }
                    });
                    return;
                }

                // Flush audio encoder on finite EOS
                if let Some(a_enc) = audio_enc.as_mut()
                    && let Ok(flushed) = a_enc.flush()
                {
                    let _ = emit_fmp4_audio_frames(
                        &mut muxer,
                        flushed,
                        audio_only_stream,
                        &mut seq,
                        mime,
                        &enc_label,
                        &tx,
                        &stop,
                    );
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn file mp4 worker: {e}")))?;

        return Ok((init_segment, mime, encoder, join));
    }

    // Remaining cases: audio is driven by a `FileMedia` audio source, paired with:
    //   - `None` (audio-only FileMedia -> MP4)
    //   - `FileImage` (`cover.ppm + song.wav as mp4`)
    //   - `ScreenCapture` (`screen.capture + bgm.wav as mp4`)
    let primary_audio_spec = extra_file_audio.first().ok_or_else(|| {
        S2Error::Parse {
            message: "file media pipeline has no active visual or audio stream".into(),
            hint: "Check `video=off` / `audio=off` options on the media source.".into(),
        }
    })?;
    let mut primary_audio_reader = adapter.open_media_file(MediaFileOpenOptions {
        path: primary_audio_spec.path.clone(),
        want_video: false,
        want_audio: true,
        target_width: None,
        color_mode: DisplayColorMode::Rgb,
        loop_media: primary_audio_spec.loop_media,
    })?;
    let audio_probe = primary_audio_reader.probe().clone();
    if !audio_probe.has_audio {
        return Err(S2Error::Adapter(format!(
            "media file `{}` contains no audio stream",
            primary_audio_spec.path
        )));
    }
    let sample_rate_hz = audio_probe.sample_rate_hz.unwrap_or(48_000).max(8_000);
    let explicit_ch = extra_file_audio
        .iter()
        .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
        .or_else(|| {
            live_audio_sources
                .iter()
                .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
        });
    let target_channels = explicit_ch
        .unwrap_or_else(|| usize::from(audio_probe.channels.unwrap_or(2).max(1)))
        .clamp(1, 8) as u16;
    let primary_audio_gain = primary_audio_spec.gain;

    let mut aux_mixer = AuxAudioMixer::open(
        adapter,
        audio_hub,
        &extra_file_audio[1..],
        &live_audio_sources,
        sample_rate_hz,
        target_channels,
    )?;

    let mut encoder_parts: Vec<String> = Vec::new();
    let mut video_runtime: Option<VideoSourceRuntime> = None;
    let mut video_enc: Option<Box<dyn VideoEncoderSession>> = None;
    let mut video_cfg: Option<H264TrackConfig> = None;
    let mut primed_video_chunk: Option<EncodedVideoChunk> = None;

    if let Some(vsrc) = visual_src {
        let (rt_src, fps) = match vsrc {
            PipelineSource::FileImage { path, width, mode } => {
                let norm = normalize_file_path(&path);
                let sig = file_signature(&norm);
                let raw = adapter.decode_image_file(&norm)?;
                let prepped = prepare_image_rgb(&raw, width, mode, true);
                (
                    VideoSourceRuntime::File {
                        path: norm,
                        width,
                        mode,
                        initial_raw: prepped,
                        initial_sig: sig,
                    },
                    1,
                )
            }
            PipelineSource::ScreenCapture {
                monitor_key,
                width,
                mode,
                interval,
                motion_filter,
            } => {
                let motion_filter = crate::watch::frame_filter::<s2_spec::DisplayPreviewScalar>(motion_filter.as_ref())?;
                let opts = DisplayCaptureOptions {
                    width,
                    mode,
                    compression: DisplayCompression::Auto,
                };
                let raw = adapter.capture_display_screenshot(monitor_key.as_deref(), opts)?;
                let prepped = prepare_image_rgb(&raw, width, mode, true);
                let fps = (1_000_000.0 / (interval.as_micros().max(4_000) as f64))
                    .round()
                    .clamp(1.0, 240.0) as u32;
                (
                    VideoSourceRuntime::Screen {
                        monitor_key,
                        width,
                        mode,
                        interval: interval.max(Duration::from_millis(8)),
                        motion_filter,
                        initial_raw: prepped,
                    },
                    fps,
                )
            }
            PipelineSource::FileMedia { .. } | PipelineSource::Audio { .. } => unreachable!(),
        };

        let (w, h, first_rgb) = match &rt_src {
            VideoSourceRuntime::Screen { initial_raw, .. }
            | VideoSourceRuntime::File { initial_raw, .. } => {
                (initial_raw.width, initial_raw.height, &initial_raw.rgb)
            }
        };

        let mut enc = adapter.open_h264_encoder_with_options(VideoEncodeOptions {
            width: w,
            height: h,
            fps,
            bitrate_kbps: spec.bitrate_kbps,
            hw: spec.hw,
        })?;
        encoder_parts.push(enc.encoder_name().to_owned());
        let mut cfg = enc.track_config();
        if cfg.sps.is_empty() || cfg.pps.is_empty() {
            let dur_90k = (90_000u32 / fps.max(1)).max(1);
            if let Some(chunk) = enc.encode_rgb(first_rgb, w, h, dur_90k, true)? {
                primed_video_chunk = Some(chunk);
            }
            cfg = enc.track_config();
        }
        video_cfg = Some(cfg);
        video_enc = Some(enc);
        video_runtime = Some(rt_src);
    }

    let mut audio_enc = adapter.open_aac_encoder(sample_rate_hz, target_channels)?;
    encoder_parts.push(audio_enc.encoder_name().to_owned());
    let audio_cfg = Some(audio_enc.track_config());

    let mut muxer = Fmp4Muxer::new(video_cfg, audio_cfg)
        .map_err(|e| S2Error::Adapter(format!("failed to initialize fMP4 muxer: {e}")))?;
    let init_segment = muxer.init_segment();
    let encoder = if encoder_parts.is_empty() {
        "rust/fmp4-muxer".to_owned()
    } else {
        encoder_parts.join("+")
    };
    let enc_label = encoder.clone();
    let worker_adapter = Arc::clone(adapter);

    let join = std::thread::Builder::new()
        .name("s2-pipeline-file-av-mp4".to_owned())
        .spawn(move || {
            let mut seq = 0u64;

            if let Some(chunk) = primed_video_chunk.take() {
                match emit_fmp4_video_chunk(
                    &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                ) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(e) => {
                        tx.send_err(e);
                        return;
                    }
                }
            }

            match (video_runtime, video_enc) {
                // Case B: `FileImage` + `FileMedia` audio -> MP4 (`cover.ppm + song.wav as mp4`)
                (
                    Some(VideoSourceRuntime::File {
                        path,
                        width,
                        mode,
                        initial_raw,
                        initial_sig,
                    }),
                    Some(mut v_enc),
                ) => {
                    let mut current_img = initial_raw;
                    let mut last_sig = initial_sig;
                    let mut last_file_poll = Instant::now();

                    if seq == 0 {
                        match v_enc.encode_rgb(
                            &current_img.rgb,
                            current_img.width,
                            current_img.height,
                            90_000,
                            true,
                        ) {
                            Ok(Some(chunk)) => {
                                if !matches!(
                                    emit_fmp4_video_chunk(
                                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                                    ),
                                    Ok(true)
                                ) {
                                    return;
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }

                    let mut audio_frames_emitted = 0u64;
                    let mut next_heartbeat_frames = u64::from(sample_rate_hz);
                    let dst_ch = usize::from(target_channels.max(1));

                    while !stop.load(Ordering::Relaxed) {
                        match primary_audio_reader.next_packet() {
                            Ok(MediaFilePacket::AudioChunk(chunk)) => {
                                let pcm = aux_mixer.mix_primary(&chunk, primary_audio_gain);
                                let chunk_frames = (pcm.len() / dst_ch) as u64;
                                match audio_enc.encode_pcm(&pcm, 1.0) {
                                    Ok(frames) => {
                                        match emit_fmp4_audio_frames(
                                            &mut muxer,
                                            frames,
                                            false,
                                            &mut seq,
                                            mime,
                                            &enc_label,
                                            &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }

                                audio_frames_emitted =
                                    audio_frames_emitted.saturating_add(chunk_frames);
                                let now = Instant::now();
                                let mut file_changed = false;
                                if now.duration_since(last_file_poll) >= FILE_IMAGE_POLL_INTERVAL {
                                    last_file_poll = now;
                                    let cur_sig = file_signature(&path);
                                    if cur_sig.is_some() && cur_sig != last_sig {
                                        last_sig = cur_sig;
                                        if let Ok(raw) = worker_adapter.decode_image_file(&path) {
                                            current_img =
                                                prepare_image_rgb(&raw, width, mode, true);
                                            file_changed = true;
                                        }
                                    }
                                }

                                let kf_req = force_keyframe.swap(false, Ordering::AcqRel);
                                if file_changed
                                    || kf_req
                                    || audio_frames_emitted >= next_heartbeat_frames
                                {
                                    while audio_frames_emitted >= next_heartbeat_frames {
                                        next_heartbeat_frames =
                                            next_heartbeat_frames.saturating_add(u64::from(sample_rate_hz));
                                    }
                                    match v_enc.encode_rgb(
                                        &current_img.rgb,
                                        current_img.width,
                                        current_img.height,
                                        90_000,
                                        true,
                                    ) {
                                        Ok(Some(chunk)) => {
                                            if !matches!(
                                                emit_fmp4_video_chunk(
                                                    &mut muxer, chunk, &mut seq, mime, &enc_label,
                                                    &tx, &stop,
                                                ),
                                                Ok(true)
                                            ) {
                                                return;
                                            }
                                        }
                                        Ok(None) => {}
                                        Err(err) => {
                                            tx.send_err(err);
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(MediaFilePacket::VideoFrame { .. }) => {}
                            Ok(MediaFilePacket::EndOfStream) => break,
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }

                    if let Ok(flushed) = v_enc.flush() {
                        for chunk in flushed {
                            let _ = emit_fmp4_video_chunk(
                                &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                            );
                        }
                    }
                    if let Ok(flushed) = audio_enc.flush() {
                        let _ = emit_fmp4_audio_frames(
                            &mut muxer, flushed, false, &mut seq, mime, &enc_label, &tx, &stop,
                        );
                    }
                }

                // Case C: Live `ScreenCapture` + `FileMedia` audio -> MP4
                (
                    Some(VideoSourceRuntime::Screen {
                        monitor_key,
                        width,
                        mode,
                        interval,
                        motion_filter,
                        initial_raw,
                    }),
                    Some(mut v_enc),
                ) => {
                    let latest_frame: Arc<Mutex<Option<RawDisplayImage>>> =
                        Arc::new(Mutex::new(Some(initial_raw)));
                    let frame_dirty = Arc::new(AtomicBool::new(seq == 0));
                    let cap_stop = Arc::clone(&stop);
                    let cap_adapter = Arc::clone(&worker_adapter);
                    let cap_latest = Arc::clone(&latest_frame);
                    let cap_dirty = Arc::clone(&frame_dirty);
                    let opts = DisplayCaptureOptions {
                        width,
                        mode,
                        compression: DisplayCompression::Auto,
                    };

                    let cap_handle = std::thread::Builder::new()
                        .name("s2-pipeline-screen-fileaudio-cap".to_owned())
                        .spawn(move || {
                            let mut session: Option<Box<dyn DisplayCaptureSession>> =
                                match cap_adapter.open_display_session(monitor_key.as_deref(), opts)
                                {
                                    Some(Ok(s)) => Some(s),
                                    _ => None,
                                };
                            let mut tracker = ScreenPhysicsTracker::new();
                            while !cap_stop.load(Ordering::Relaxed) {
                                let raw_res = if let Some(sess) = session.as_mut() {
                                    match sess.capture_next() {
                                        Ok(Some(raw)) => Ok(Some(raw)),
                                        Ok(None) => Ok(None),
                                        Err(_) => {
                                            session = None;
                                            cap_adapter
                                                .capture_display_screenshot(
                                                    monitor_key.as_deref(),
                                                    opts,
                                                )
                                                .map(Some)
                                        }
                                    }
                                } else {
                                    cap_adapter
                                        .capture_display_screenshot(monitor_key.as_deref(), opts)
                                        .map(Some)
                                };
                                if let Ok(Some(raw)) = raw_res {
                                    let prepped = prepare_image_rgb(&raw, width, mode, true);
                                    let pass = if motion_filter.is_some() {
                                        let pkt = tracker.process_encoded(
                                            cap_adapter.as_ref(),
                                            &prepped,
                                            opts,
                                            false,
                                            now_epoch_ms(),
                                            false,
                                        );
                                        matches_motion_filter(&pkt, motion_filter.as_ref())
                                            .unwrap_or(false)
                                    } else {
                                        true
                                    };
                                    if pass {
                                        let mut g = cap_latest
                                            .lock()
                                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                                        *g = Some(prepped);
                                        cap_dirty.store(true, Ordering::Release);
                                    }
                                }
                                let mut slept = Duration::ZERO;
                                while slept < interval && !cap_stop.load(Ordering::Relaxed) {
                                    let step = Duration::from_millis(4).min(interval - slept);
                                    std::thread::sleep(step);
                                    slept += step;
                                }
                            }
                        })
                        .ok();

                    let dur_90k = ((interval.as_micros() * 90) / 1_000)
                        .clamp(1, u32::MAX as u128) as u32;
                    let mut audio_eof = false;
                    let mut first_video = seq == 0;

                    while !stop.load(Ordering::Relaxed) {
                        let mut pending_audio: Vec<Fmp4Sample> = Vec::new();
                        if !audio_eof {
                            match primary_audio_reader.next_packet() {
                                Ok(MediaFilePacket::AudioChunk(chunk)) => {
                                    let pcm = aux_mixer.mix_primary(&chunk, primary_audio_gain);
                                    match audio_enc.encode_pcm(&pcm, 1.0) {
                                        Ok(frames) => {
                                            for f in frames {
                                                pending_audio.push(Fmp4Sample {
                                                    data: f.data,
                                                    duration: f.sample_count.max(1),
                                                    is_sync: true,
                                                });
                                            }
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                                Ok(MediaFilePacket::VideoFrame { .. }) => {}
                                Ok(MediaFilePacket::EndOfStream) => {
                                    audio_eof = true;
                                }
                                Err(err) => {
                                    tx.send_err(err);
                                    break;
                                }
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(10));
                        }

                        let mut pending_video: Vec<Fmp4Sample> = Vec::new();
                        let mut has_keyframe = false;
                        let want_kf =
                            first_video || force_keyframe.swap(false, Ordering::AcqRel);
                        if frame_dirty.swap(false, Ordering::AcqRel) || want_kf {
                            first_video = false;
                            let maybe_img = latest_frame
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .clone();
                            if let Some(img) = maybe_img {
                                match v_enc.encode_rgb(
                                    &img.rgb, img.width, img.height, dur_90k, want_kf,
                                ) {
                                    Ok(Some(chunk)) => {
                                        has_keyframe = chunk.is_keyframe;
                                        pending_video.push(Fmp4Sample {
                                            data: chunk.avcc,
                                            duration: chunk.duration_90k.max(1),
                                            is_sync: chunk.is_keyframe,
                                        });
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        tx.send_err(err);
                                        break;
                                    }
                                }
                            }
                        }

                        let frag_res = match (!pending_video.is_empty(), !pending_audio.is_empty())
                        {
                            (true, true) => {
                                Some(muxer.mux_av_fragment(&pending_video, &pending_audio))
                            }
                            (true, false) => Some(muxer.video_fragment(&pending_video)),
                            (false, true) => Some(muxer.audio_fragment(&pending_audio)),
                            (false, false) => None,
                        };
                        if let Some(res) = frag_res {
                            match res {
                                Ok(frag) => {
                                    seq += 1;
                                    if !tx.send_chunk(
                                        MediaPipelineChunk {
                                            bytes: Arc::new(frag),
                                            is_keyframe: has_keyframe,
                                            seq,
                                            mime,
                                            encoder: enc_label.clone(),
                                        },
                                        &stop,
                                    ) {
                                        break;
                                    }
                                }
                                Err(e) => {
                                    tx.send_err(S2Error::Adapter(e));
                                    break;
                                }
                            }
                        }
                    }

                    stop.store(true, Ordering::SeqCst);
                    if let Some(h) = cap_handle {
                        let _ = h.join();
                    }
                }

                // Case D: Audio-only `FileMedia` -> MP4 (`song.wav as mp4`)
                (None, None) => {
                    while !stop.load(Ordering::Relaxed) {
                        match primary_audio_reader.next_packet() {
                            Ok(MediaFilePacket::AudioChunk(chunk)) => {
                                let pcm = aux_mixer.mix_primary(&chunk, primary_audio_gain);
                                match audio_enc.encode_pcm(&pcm, 1.0) {
                                    Ok(frames) => {
                                        match emit_fmp4_audio_frames(
                                            &mut muxer,
                                            frames,
                                            true,
                                            &mut seq,
                                            mime,
                                            &enc_label,
                                            &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => {}
                                            Ok(false) => return,
                                            Err(err) => {
                                                tx.send_err(err);
                                                return;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        tx.send_err(err);
                                        return;
                                    }
                                }
                            }
                            Ok(MediaFilePacket::VideoFrame { .. }) => {}
                            Ok(MediaFilePacket::EndOfStream) => break,
                            Err(err) => {
                                tx.send_err(err);
                                return;
                            }
                        }
                    }

                    if !stop.load(Ordering::Relaxed)
                        && let Some(mut live_mixer) = aux_mixer.into_live_mixer()
                    {
                        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                            .enable_time()
                            .build()
                        else {
                            return;
                        };
                        rt.block_on(async move {
                            while !stop.load(Ordering::Relaxed) {
                                match tokio::time::timeout(
                                    Duration::from_millis(50),
                                    live_mixer.primary.sub.rx.recv(),
                                )
                                .await
                                {
                                    Ok(Ok(chunk)) => {
                                        let (pcm, eff_gain) = live_mixer.mix_primary_chunk(&chunk);
                                        match audio_enc.encode_pcm(&pcm, eff_gain) {
                                            Ok(frames) => {
                                                if !matches!(
                                                    emit_fmp4_audio_frames(
                                                        &mut muxer,
                                                        frames,
                                                        true,
                                                        &mut seq,
                                                        mime,
                                                        &enc_label,
                                                        &tx,
                                                        &stop,
                                                    ),
                                                    Ok(true)
                                                ) {
                                                    break;
                                                }
                                            }
                                            Err(err) => {
                                                tx.send_err(err);
                                                break;
                                            }
                                        }
                                    }
                                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                    Err(_) => continue,
                                }
                            }
                        });
                        return;
                    }

                    if let Ok(flushed) = audio_enc.flush() {
                        let _ = emit_fmp4_audio_frames(
                            &mut muxer, flushed, true, &mut seq, mime, &enc_label, &tx, &stop,
                        );
                    }
                }

                _ => {}
            }
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn file av mp4 worker: {e}")))?;

    Ok((init_segment, mime, encoder, join))
}
