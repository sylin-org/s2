use super::*;

pub(super) fn start_image_pipeline_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let prefer_jpeg = spec.output.prefers_jpeg();
    let mime = spec.output.as_mime();

    let source = spec.sources[0].clone();
    match source {
        PipelineSource::FileImage { path, width, mode } => {
            let norm_path = normalize_file_path(&path);
            let opts = DisplayCaptureOptions {
                width,
                mode,
                compression: DisplayCompression::Auto,
            };
            let initial_raw = adapter.decode_image_file(&norm_path)?;
            let initial_enc =
                encode_display_with_ladder(adapter.as_ref(), &initial_raw, opts, prefer_jpeg);
            let encoder = initial_enc.encoder.clone();
            let init_sig = file_signature(&norm_path);
            let worker_adapter = Arc::clone(adapter);
            let initial_bytes = Arc::new(initial_enc.bytes);
            let enc_label = encoder.clone();

            let join = std::thread::Builder::new()
                .name("s2-pipeline-file-img".to_owned())
                .spawn(move || {
                    let mut seq = 1u64;
                    if !tx.send_chunk(
                        MediaPipelineChunk {
                            bytes: initial_bytes,
                            is_keyframe: true,
                            seq,
                            mime,
                            encoder: enc_label.clone(),
                        },
                        &stop,
                    ) {
                        return;
                    }
                    let mut last_sig = init_sig;
                    while !stop.load(Ordering::Relaxed) {
                        for _ in 0..10 {
                            if stop.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        let cur_sig = file_signature(&norm_path);
                        if cur_sig.is_none() || cur_sig == last_sig {
                            continue;
                        }
                        last_sig = cur_sig;
                        match worker_adapter.decode_image_file(&norm_path) {
                            Ok(raw) => {
                                let encoded = encode_display_with_ladder(
                                    worker_adapter.as_ref(),
                                    &raw,
                                    opts,
                                    prefer_jpeg,
                                );
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(encoded.bytes),
                                        is_keyframe: true,
                                        seq,
                                        mime,
                                        encoder: encoded.encoder,
                                    },
                                    &stop,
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
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn file image pipeline worker: {e}"))
                })?;

            Ok((Vec::new(), mime, encoder, join))
        }
        PipelineSource::FileMedia {
            path,
            width,
            mode,
            loop_media,
            ..
        } => {
            let norm_path = normalize_file_path(&path);
            let probe = adapter.probe_media_file(&norm_path)?;
            if !probe.has_video {
                return Err(S2Error::Adapter(format!(
                    "media file `{norm_path}` contains no video stream"
                )));
            }
            let mut reader = adapter.open_media_file(MediaFileOpenOptions {
                path: norm_path.clone(),
                want_video: true,
                want_audio: false,
                target_width: width,
                color_mode: mode,
                loop_media,
            })?;
            let opts = DisplayCaptureOptions {
                width,
                mode,
                compression: DisplayCompression::Auto,
            };
            let first_raw = loop {
                match reader.next_packet()? {
                    MediaFilePacket::VideoFrame { image, .. } => break image,
                    MediaFilePacket::AudioChunk(_) => continue,
                    MediaFilePacket::EndOfStream => {
                        return Err(S2Error::Adapter(format!(
                            "media file `{norm_path}` yielded no video frames"
                        )));
                    }
                }
            };
            let initial_enc =
                encode_display_with_ladder(adapter.as_ref(), &first_raw, opts, prefer_jpeg);
            let encoder = initial_enc.encoder.clone();
            let initial_bytes = Arc::new(initial_enc.bytes);
            let worker_adapter = Arc::clone(adapter);
            let enc_label = encoder.clone();

            let join = std::thread::Builder::new()
                .name("s2-pipeline-file-vid-img".to_owned())
                .spawn(move || {
                    let mut seq = 1u64;
                    if !tx.send_chunk(
                        MediaPipelineChunk {
                            bytes: initial_bytes,
                            is_keyframe: true,
                            seq,
                            mime,
                            encoder: enc_label.clone(),
                        },
                        &stop,
                    ) {
                        return;
                    }
                    while !stop.load(Ordering::Relaxed) {
                        match reader.next_packet() {
                            Ok(MediaFilePacket::VideoFrame { image, .. }) => {
                                let encoded = encode_display_with_ladder(
                                    worker_adapter.as_ref(),
                                    &image,
                                    opts,
                                    prefer_jpeg,
                                );
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(encoded.bytes),
                                        is_keyframe: true,
                                        seq,
                                        mime,
                                        encoder: encoded.encoder,
                                    },
                                    &stop,
                                ) {
                                    break;
                                }
                            }
                            Ok(MediaFilePacket::AudioChunk(_)) => {}
                            Ok(MediaFilePacket::EndOfStream) => break,
                            Err(err) => {
                                tx.send_err(err);
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn file video image worker: {e}"))
                })?;

            Ok((Vec::new(), mime, encoder, join))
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
            let initial_raw = adapter.capture_display_screenshot(monitor_key.as_deref(), opts)?;
            let initial_enc =
                encode_display_with_ladder(adapter.as_ref(), &initial_raw, opts, prefer_jpeg);
            let encoder = initial_enc.encoder.clone();
            let worker_adapter = Arc::clone(adapter);
            let enc_label = encoder.clone();

            let join = std::thread::Builder::new()
                .name("s2-pipeline-screen-img".to_owned())
                .spawn(move || {
                    let mut tracker = ScreenPhysicsTracker::new();
                    let mut session: Option<Box<dyn DisplayCaptureSession>> =
                        match worker_adapter.open_display_session(monitor_key.as_deref(), opts) {
                            Some(Ok(s)) => Some(s),
                            _ => None,
                        };
                    let mut seq = 0u64;
                    let target_interval = interval.max(Duration::from_millis(8));
                    while !stop.load(Ordering::Relaxed) {
                        let raw_res = if let Some(sess) = session.as_mut() {
                            match sess.capture_next() {
                                Ok(Some(img)) => Ok(Some(img)),
                                Ok(None) => Ok(None),
                                Err(_) => {
                                    session = None;
                                    worker_adapter
                                        .capture_display_screenshot(monitor_key.as_deref(), opts)
                                        .map(Some)
                                }
                            }
                        } else {
                            worker_adapter
                                .capture_display_screenshot(monitor_key.as_deref(), opts)
                                .map(Some)
                        };

                        match raw_res {
                            Ok(Some(raw)) => {
                                let pkt = tracker.process_encoded(
                                    worker_adapter.as_ref(),
                                    &raw,
                                    opts,
                                    prefer_jpeg,
                                    now_epoch_ms(),
                                    false,
                                );
                                match matches_motion_filter(&pkt, motion_filter.as_ref()) {
                                    Ok(true) => {
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: pkt.raw_bytes,
                                                is_keyframe: true,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &stop,
                                        ) {
                                            break;
                                        }
                                    }
                                    Ok(false) => {}
                                    Err(err) => {
                                        tx.send_err(err);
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
                        let mut slept = Duration::ZERO;
                        while slept < target_interval && !stop.load(Ordering::Relaxed) {
                            let step = Duration::from_millis(5).min(target_interval - slept);
                            std::thread::sleep(step);
                            slept += step;
                        }
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn screen image pipeline worker: {e}"))
                })?;

            Ok((Vec::new(), mime, encoder, join))
        }
        PipelineSource::Audio { .. } => Err(S2Error::Parse {
            message: "audio source cannot drive an image pipeline worker".into(),
            hint: "Use `as wav`, `as aac`, `as mp3`, or `as mp4`.".into(),
        }),
    }
}
