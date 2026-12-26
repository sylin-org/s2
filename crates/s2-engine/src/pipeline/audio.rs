use super::*;

pub(super) fn start_audio_wav_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    tx: PipelineTx,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let file_audio_sources = extract_file_audio_sources(spec);
    let live_audio_sources = extract_audio_sources(spec);
    let mime = S2OutputFormat::AudioWav.as_mime();
    let encoder = "rust/wav".to_owned();
    let enc_label = encoder.clone();

    if !file_audio_sources.is_empty() {
        let primary_spec = &file_audio_sources[0];
        let mut primary_reader = adapter.open_media_file(MediaFileOpenOptions {
            path: primary_spec.path.clone(),
            want_video: false,
            want_audio: true,
            target_width: None,
            color_mode: DisplayColorMode::Rgb,
            loop_media: primary_spec.loop_media,
        })?;
        let probe = primary_reader.probe().clone();
        if !probe.has_audio {
            return Err(S2Error::Adapter(format!(
                "media file `{}` contains no audio stream",
                primary_spec.path
            )));
        }
        let sample_rate_hz = probe.sample_rate_hz.unwrap_or(48_000).max(8_000);
        let explicit_ch = file_audio_sources
            .iter()
            .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
            .or_else(|| {
                live_audio_sources
                    .iter()
                    .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
            });
        let target_channels = explicit_ch
            .unwrap_or_else(|| usize::from(probe.channels.unwrap_or(2).max(1)))
            .clamp(1, 8) as u16;
        let primary_gain = primary_spec.gain;

        let mut aux = AuxAudioMixer::open(
            adapter,
            audio_hub,
            &file_audio_sources[1..],
            &live_audio_sources,
            sample_rate_hz,
            target_channels,
        )?;
        let init_segment = wav_streaming_header(sample_rate_hz, target_channels);

        let join = std::thread::Builder::new()
            .name("s2-pipeline-file-wav".to_owned())
            .spawn(move || {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match primary_reader.next_packet() {
                        Ok(MediaFilePacket::AudioChunk(chunk)) => {
                            let pcm = aux.mix_primary(&chunk, primary_gain);
                            let bytes = f32_pcm_to_i16le_bytes(&pcm, 1.0);
                            if !bytes.is_empty() {
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(bytes),
                                        is_keyframe: true,
                                        seq,
                                        mime,
                                        encoder: enc_label.clone(),
                                    },
                                    &stop,
                                ) {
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

                // If live audio tracks remain after a finite file finishes, keep streaming live tracks.
                if !stop.load(Ordering::Relaxed)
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
                                    let bytes = f32_pcm_to_i16le_bytes(&pcm, eff_gain);
                                    if !bytes.is_empty() {
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: Arc::new(bytes),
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
                                }
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => continue,
                            }
                        }
                    });
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn file wav worker: {e}")))?;

        return Ok((init_segment, mime, encoder, join));
    }

    let mut mixer = MultiTrackAudioMixer::open(audio_hub, adapter, &live_audio_sources)?;
    let init_segment = wav_streaming_header(mixer.sample_rate_hz, mixer.target_channels);

    let join = std::thread::Builder::new()
        .name("s2-pipeline-wav".to_owned())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match tokio::time::timeout(
                        Duration::from_millis(50),
                        mixer.primary.sub.rx.recv(),
                    )
                    .await
                    {
                        Ok(Ok(chunk)) => {
                            let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                            let bytes = f32_pcm_to_i16le_bytes(&pcm, eff_gain);
                            if !bytes.is_empty() {
                                seq += 1;
                                if !tx.send_chunk(
                                    MediaPipelineChunk {
                                        bytes: Arc::new(bytes),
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
                        }
                        Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                        Ok(Err(broadcast::error::RecvError::Closed)) => break,
                        Err(_) => continue,
                    }
                }
            });
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn wav pipeline worker: {e}")))?;

    Ok((init_segment, mime, encoder, join))
}

pub(super) fn start_audio_encoded_worker(
    adapter: &Arc<dyn PlatformAdapter>,
    audio_hub: &Arc<AudioTapHub>,
    spec: &PipelineSpec,
    is_mp3: bool,
    tx: PipelineTx,
    stop: Arc<AtomicBool>,
) -> WorkerLaunchResult {
    let file_audio_sources = extract_file_audio_sources(spec);
    let live_audio_sources = extract_audio_sources(spec);
    let mime = if is_mp3 {
        S2OutputFormat::AudioMp3.as_mime()
    } else {
        S2OutputFormat::AudioAac.as_mime()
    };

    if !file_audio_sources.is_empty() {
        let primary_spec = &file_audio_sources[0];
        let mut primary_reader = adapter.open_media_file(MediaFileOpenOptions {
            path: primary_spec.path.clone(),
            want_video: false,
            want_audio: true,
            target_width: None,
            color_mode: DisplayColorMode::Rgb,
            loop_media: primary_spec.loop_media,
        })?;
        let probe = primary_reader.probe().clone();
        if !probe.has_audio {
            return Err(S2Error::Adapter(format!(
                "media file `{}` contains no audio stream",
                primary_spec.path
            )));
        }
        let sample_rate = probe.sample_rate_hz.unwrap_or(48_000).max(8_000);
        let explicit_ch = file_audio_sources
            .iter()
            .find_map(|s| s.channels.and_then(AudioChannelLayout::channel_count))
            .or_else(|| {
                live_audio_sources
                    .iter()
                    .find_map(|(_, _, _, ch)| ch.and_then(AudioChannelLayout::channel_count))
            });
        let channels = explicit_ch
            .unwrap_or_else(|| usize::from(probe.channels.unwrap_or(2).max(1)))
            .clamp(1, 8) as u16;
        let primary_gain = primary_spec.gain;

        let mut aux = AuxAudioMixer::open(
            adapter,
            audio_hub,
            &file_audio_sources[1..],
            &live_audio_sources,
            sample_rate,
            channels,
        )?;
        let mut enc = if is_mp3 {
            adapter.open_mp3_encoder(sample_rate, channels)?
        } else {
            adapter.open_aac_encoder(sample_rate, channels)?
        };
        let encoder = enc.encoder_name().to_owned();
        let enc_label = encoder.clone();

        let join = std::thread::Builder::new()
            .name(if is_mp3 {
                "s2-pipeline-file-mp3".to_owned()
            } else {
                "s2-pipeline-file-aac".to_owned()
            })
            .spawn(move || {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match primary_reader.next_packet() {
                        Ok(MediaFilePacket::AudioChunk(chunk)) => {
                            let pcm = aux.mix_primary(&chunk, primary_gain);
                            match enc.encode_pcm(&pcm, 1.0) {
                                Ok(frames) => {
                                    for frame in frames {
                                        if frame.data.is_empty() {
                                            continue;
                                        }
                                        let payload = if is_mp3 {
                                            frame.data
                                        } else {
                                            ensure_adts_frame(&frame.data, sample_rate, channels)
                                        };
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: Arc::new(payload),
                                                is_keyframe: true,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &stop,
                                        ) {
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

                // If live audio tracks remain after a finite file finishes, keep streaming live tracks.
                if !stop.load(Ordering::Relaxed)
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
                                    match enc.encode_pcm(&pcm, eff_gain) {
                                        Ok(frames) => {
                                            for frame in frames {
                                                if frame.data.is_empty() {
                                                    continue;
                                                }
                                                let payload = if is_mp3 {
                                                    frame.data
                                                } else {
                                                    ensure_adts_frame(
                                                        &frame.data,
                                                        sample_rate,
                                                        channels,
                                                    )
                                                };
                                                seq += 1;
                                                if !tx.send_chunk(
                                                    MediaPipelineChunk {
                                                        bytes: Arc::new(payload),
                                                        is_keyframe: true,
                                                        seq,
                                                        mime,
                                                        encoder: enc_label.clone(),
                                                    },
                                                    &stop,
                                                ) {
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
                                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                                Err(_) => continue,
                            }
                        }
                    });
                    return;
                }

                if let Ok(flushed) = enc.flush() {
                    for frame in flushed {
                        if frame.data.is_empty() {
                            continue;
                        }
                        let payload = if is_mp3 {
                            frame.data
                        } else {
                            ensure_adts_frame(&frame.data, sample_rate, channels)
                        };
                        seq += 1;
                        if !tx.send_chunk(
                            MediaPipelineChunk {
                                bytes: Arc::new(payload),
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
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn file audio worker: {e}")))?;

        return Ok((Vec::new(), mime, encoder, join));
    }

    let mut mixer = MultiTrackAudioMixer::open(audio_hub, adapter, &live_audio_sources)?;
    let mut enc = if is_mp3 {
        adapter.open_mp3_encoder(mixer.sample_rate_hz, mixer.target_channels)?
    } else {
        adapter.open_aac_encoder(mixer.sample_rate_hz, mixer.target_channels)?
    };

    let encoder = enc.encoder_name().to_owned();
    let enc_label = encoder.clone();
    let sample_rate = mixer.sample_rate_hz;
    let channels = mixer.target_channels;

    let join = std::thread::Builder::new()
        .name(if is_mp3 {
            "s2-pipeline-mp3".to_owned()
        } else {
            "s2-pipeline-aac".to_owned()
        })
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    match tokio::time::timeout(
                        Duration::from_millis(50),
                        mixer.primary.sub.rx.recv(),
                    )
                    .await
                    {
                        Ok(Ok(chunk)) => {
                            let (pcm, eff_gain) = mixer.mix_primary_chunk(&chunk);
                            match enc.encode_pcm(&pcm, eff_gain) {
                                Ok(frames) => {
                                    for frame in frames {
                                        if frame.data.is_empty() {
                                            continue;
                                        }
                                        let payload = if is_mp3 {
                                            frame.data
                                        } else {
                                            ensure_adts_frame(&frame.data, sample_rate, channels)
                                        };
                                        seq += 1;
                                        if !tx.send_chunk(
                                            MediaPipelineChunk {
                                                bytes: Arc::new(payload),
                                                is_keyframe: true,
                                                seq,
                                                mime,
                                                encoder: enc_label.clone(),
                                            },
                                            &stop,
                                        ) {
                                            return;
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
        })
        .map_err(|e| S2Error::Adapter(format!("failed to spawn audio pipeline worker: {e}")))?;

    Ok((Vec::new(), mime, encoder, join))
}
