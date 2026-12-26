use super::*;

pub(super) fn start_video_mp4_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    force_keyframe: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    if spec
        .sources
        .iter()
        .any(|s| matches!(s, PipelineSource::FileMedia { .. }))
    {
        return start_file_media_mp4_worker(adapter, audio_hub, spec, tx, force_keyframe, stop);
    }

    let image_src = spec
        .sources
        .iter()
        .find(|s| s.signal_kind() == SignalKind::Image)
        .cloned();
    let audio_sources = extract_audio_sources(spec);

    // 1. Initialize optional video source + H.264 encoder
    let mut video_runtime: Option<VideoSourceRuntime> = None;
    let mut video_enc: Option<Box<dyn VideoEncoderSession>> = None;
    let mut video_cfg: Option<H264TrackConfig> = None;
    let mut primed_video_chunk: Option<EncodedVideoChunk> = None;
    let mut encoder_parts: Vec<String> = Vec::new();

    if let Some(src) = image_src {
        let (rt_src, fps) = match src {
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
            PipelineSource::Audio { .. } | PipelineSource::FileMedia { .. } => unreachable!(),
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
        // If encoder generates SPS/PPS lazily on the first IDR frame, prime it right now.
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

    // 2. Initialize optional audio mixer + AAC encoder
    let mut audio_mixer: Option<MultiTrackAudioMixer> = None;
    let mut audio_enc: Option<Box<dyn AudioEncoderSession>> = None;
    let mut audio_cfg: Option<AacTrackConfig> = None;

    if !audio_sources.is_empty() {
        let mixer = MultiTrackAudioMixer::open(audio_hub, adapter, &audio_sources)?;
        let enc = adapter.open_aac_encoder(mixer.sample_rate_hz, mixer.target_channels)?;
        encoder_parts.push(enc.encoder_name().to_owned());
        audio_cfg = Some(enc.track_config());
        audio_enc = Some(enc);
        audio_mixer = Some(mixer);
    }

    // 3. Build fMP4 muxer & cache `ftyp + moov` init segment
    let mut muxer = Fmp4Muxer::new(video_cfg, audio_cfg)
        .map_err(|e| S2Error::Adapter(format!("failed to initialize fMP4 muxer: {e}")))?;
    let init_segment = muxer.init_segment();
    let mime = S2OutputFormat::VideoMp4.as_mime();
    let encoder = if encoder_parts.is_empty() {
        "rust/fmp4-muxer".to_owned()
    } else {
        encoder_parts.join("+")
    };
    let enc_label = encoder.clone();
    let worker_adapter = Arc::clone(adapter);

    let join = std::thread::Builder::new()
        .name("s2-pipeline-mp4".to_owned())
        .spawn(move || {
            let mut seq = 0u64;

            // Emit primed initial video fragment immediately if we encoded one during init.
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

            match (video_runtime, video_enc, audio_mixer, audio_enc) {
                // Case 1: Video-only ScreenCapture -> MP4
                (Some(VideoSourceRuntime::Screen {
                    monitor_key,
                    width,
                    mode,
                    interval,
                    motion_filter,
                    initial_raw,
                }), Some(mut v_enc), None, None) => {
                    let opts = DisplayCaptureOptions {
                        width,
                        mode,
                        compression: DisplayCompression::Auto,
                    };
                    let mut session: Option<Box<dyn DisplayCaptureSession>> =
                        match worker_adapter.open_display_session(monitor_key.as_deref(), opts) {
                            Some(Ok(s)) => Some(s),
                            _ => None,
                        };
                    let mut tracker = ScreenPhysicsTracker::new();
                    let mut last_img = initial_raw;
                    let dur_90k = ((interval.as_micros() * 90) / 1_000)
                        .clamp(1, u32::MAX as u128) as u32;
                    let mut first_emit = seq == 0;

                    while !stop.load(Ordering::Relaxed) {
                        let want_kf = first_emit || force_keyframe.swap(false, Ordering::AcqRel);
                        let captured = if first_emit {
                            first_emit = false;
                            Ok(Some(last_img.clone()))
                        } else if let Some(sess) = session.as_mut() {
                            match sess.capture_next() {
                                Ok(Some(raw)) => Ok(Some(prepare_image_rgb(&raw, width, mode, true))),
                                Ok(None) => Ok(None),
                                Err(_) => {
                                    session = None;
                                    worker_adapter
                                        .capture_display_screenshot(monitor_key.as_deref(), opts)
                                        .map(|raw| Some(prepare_image_rgb(&raw, width, mode, true)))
                                }
                            }
                        } else {
                            worker_adapter
                                .capture_display_screenshot(monitor_key.as_deref(), opts)
                                .map(|raw| Some(prepare_image_rgb(&raw, width, mode, true)))
                        };

                        let frame_to_encode = match captured {
                            Ok(Some(img)) => {
                                let pass = if motion_filter.is_some() && !want_kf {
                                    let pkt = tracker.process_encoded(
                                        worker_adapter.as_ref(),
                                        &img,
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
                                last_img = img;
                                if pass || want_kf {
                                    Some(&last_img)
                                } else {
                                    None
                                }
                            }
                            Ok(None) if want_kf => Some(&last_img),
                            Ok(None) => None,
                            Err(err) => {
                                tx.send_err(err);
                                break;
                            }
                        };

                        if let Some(img) = frame_to_encode {
                            match v_enc.encode_rgb(&img.rgb, img.width, img.height, dur_90k, want_kf)
                            {
                                Ok(Some(chunk)) => {
                                    match emit_fmp4_video_chunk(
                                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                                    ) {
                                        Ok(true) => {}
                                        Ok(false) => break,
                                        Err(e) => {
                                            tx.send_err(e);
                                            break;
                                        }
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    tx.send_err(err);
                                    break;
                                }
                            }
                        }

                        let mut slept = Duration::ZERO;
                        while slept < interval && !stop.load(Ordering::Relaxed) {
                            if force_keyframe.load(Ordering::Acquire) {
                                break;
                            }
                            let step = Duration::from_millis(4).min(interval - slept);
                            std::thread::sleep(step);
                            slept += step;
                        }
                    }
                }

                // Case 2: Reactive FileImage (+ optional Audio) -> MP4
                (Some(VideoSourceRuntime::File {
                    path,
                    width,
                    mode,
                    initial_raw,
                    initial_sig,
                }), Some(mut v_enc), mut a_mixer, mut a_enc) => {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    rt.block_on(async move {
                        let mut current_img = initial_raw;
                        let mut last_sig = initial_sig;
                        let mut last_video_emit = Instant::now();
                        let mut last_file_poll = Instant::now();

                        // Emit initial IDR frame immediately if not already primed.
                        if seq == 0 {
                            match v_enc.encode_rgb(
                                &current_img.rgb,
                                current_img.width,
                                current_img.height,
                                90_000,
                                true,
                            ) {
                                Ok(Some(chunk)) => {
                                    match emit_fmp4_video_chunk(
                                        &mut muxer, chunk, &mut seq, mime, &enc_label, &tx, &stop,
                                    ) {
                                        Ok(true) => last_video_emit = Instant::now(),
                                        Ok(false) => return,
                                        Err(e) => {
                                            tx.send_err(e);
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

                        while !stop.load(Ordering::Relaxed) {
                            // 1. Pull next audio chunk if audio track is active (with short timeout)
                            if let (Some(mixer), Some(enc)) = (a_mixer.as_mut(), a_enc.as_mut()) {
                                match tokio::time::timeout(
                                    Duration::from_millis(35),
                                    mixer.primary.sub.rx.recv(),
                                )
                                .await
                                {
                                    Ok(Ok(chunk)) => {
                                        let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                                        match enc.encode_pcm(&pcm, eff_gain) {
                                            Ok(frames) => {
                                                match emit_fmp4_audio_frames(
                                                    &mut muxer, frames, false, &mut seq, mime,
                                                    &enc_label, &tx, &stop,
                                                ) {
                                                    Ok(true) => {}
                                                    Ok(false) => break,
                                                    Err(e) => {
                                                        tx.send_err(e);
                                                        break;
                                                    }
                                                }
                                            }
                                            Err(err) => {
                                                tx.send_err(err);
                                                break;
                                            }
                                        }
                                    }
                                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                    Err(_) => {}
                                }
                            } else {
                                tokio::time::sleep(Duration::from_millis(35)).await;
                            }

                            // 2. Check for on-disk file modifications every 250ms
                            let now = Instant::now();
                            let mut file_changed = false;
                            if now.duration_since(last_file_poll) >= FILE_IMAGE_POLL_INTERVAL {
                                last_file_poll = now;
                                let cur_sig = file_signature(&path);
                                if cur_sig.is_some() && cur_sig != last_sig {
                                    last_sig = cur_sig;
                                    match worker_adapter.decode_image_file(&path) {
                                        Ok(raw) => {
                                            current_img = prepare_image_rgb(&raw, width, mode, true);
                                            file_changed = true;
                                        }
                                        Err(err) => {
                                            tx.send_err(err);
                                            break;
                                        }
                                    }
                                }
                            }

                            // 3. Emit immediate IDR on file change, late-joiner force_keyframe, or 1 Hz VFR heartbeat
                            let kf_requested = force_keyframe.swap(false, Ordering::AcqRel);
                            let heartbeat_due =
                                now.duration_since(last_video_emit) >= STATIC_IMAGE_HEARTBEAT_INTERVAL;

                            if file_changed || kf_requested || heartbeat_due {
                                let elapsed_90k = ((now
                                    .duration_since(last_video_emit)
                                    .as_micros()
                                    * 90)
                                    / 1_000)
                                    .clamp(1_500, 900_000)
                                    as u32;
                                match v_enc.encode_rgb(
                                    &current_img.rgb,
                                    current_img.width,
                                    current_img.height,
                                    elapsed_90k,
                                    true,
                                ) {
                                    Ok(Some(chunk)) => {
                                        match emit_fmp4_video_chunk(
                                            &mut muxer, chunk, &mut seq, mime, &enc_label, &tx,
                                            &stop,
                                        ) {
                                            Ok(true) => last_video_emit = Instant::now(),
                                            Ok(false) => break,
                                            Err(e) => {
                                                tx.send_err(e);
                                                break;
                                            }
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        tx.send_err(err);
                                        break;
                                    }
                                }
                            }
                        }
                    });
                }

                // Case 3: Live ScreenCapture + Live Audio -> MP4
                (Some(VideoSourceRuntime::Screen {
                    monitor_key,
                    width,
                    mode,
                    interval,
                    motion_filter,
                    initial_raw,
                }), Some(mut v_enc), Some(mut mixer), Some(mut a_enc)) => {
                    let latest_frame: Arc<Mutex<Option<RawDisplayImage>>> =
                        Arc::new(Mutex::new(Some(initial_raw.clone())));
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

                    // Dedicated non-blocking screen capture feeder thread so display capture never stalls audio.
                    let cap_handle = std::thread::Builder::new()
                        .name("s2-pipeline-av-cap".to_owned())
                        .spawn(move || {
                            let mut session: Option<Box<dyn DisplayCaptureSession>> =
                                match cap_adapter.open_display_session(monitor_key.as_deref(), opts) {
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

                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_time()
                        .build()
                    else {
                        return;
                    };
                    let dur_90k = ((interval.as_micros() * 90) / 1_000)
                        .clamp(1, u32::MAX as u128) as u32;
                    let loop_stop = Arc::clone(&stop);

                    rt.block_on(async move {
                        let mut first_video = seq == 0;
                        while !loop_stop.load(Ordering::Relaxed) {
                            let mut pending_audio: Vec<Fmp4Sample> = Vec::new();
                            match tokio::time::timeout(
                                Duration::from_millis(20),
                                mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                                    match a_enc.encode_pcm(&pcm, eff_gain) {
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
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => {}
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
                                            &loop_stop,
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
                    });

                    stop.store(true, Ordering::SeqCst);
                    if let Some(h) = cap_handle {
                        let _ = h.join();
                    }
                }

                // Case 4: Audio-only -> MP4
                (None, None, Some(mut mixer), Some(mut a_enc)) => {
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
                                mixer.primary.sub.rx.recv(),
                            )
                            .await
                            {
                                Ok(Ok(chunk)) => {
                                    let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                                    match a_enc.encode_pcm(&pcm, eff_gain) {
                                        Ok(frames) => {
                                            match emit_fmp4_audio_frames(
                                                &mut muxer, frames, true, &mut seq, mime,
                                                &enc_label, &tx, &stop,
                                            ) {
                                                Ok(true) => {}
                                                Ok(false) => break,
                                                Err(e) => {
                                                    tx.send_err(e);
                                                    break;
                                                }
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
                }

                _ => {}
            }
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn mp4 pipeline worker: {e}")))?;

    Ok((init_segment, mime, encoder, join))
}
