//! Terminal framing. All sources and transformations have already been resolved.
use super::*;
use crate::dsp::SpectrumProcessor;

pub(super) struct Output {
    sink: SinkNode,
    pub mime: &'static str,
    pub encoder: String,
    pub init: Vec<u8>,
    pub seq: u64,
    take: Option<usize>,
    adapter: Arc<dyn MediaAdapter>,
    options: DisplayCaptureOptions,
    audio: Option<Box<dyn AudioEncoderSession>>,
    video: Option<Box<dyn VideoEncoderSession>>,
    spectrum: Option<Box<SpectrumProcessor>>,
    muxer: Option<Fmp4Muxer>,
    last_video: Option<u64>,
    default_ticks: u32,
    tx: PipelineTx,
    stop: Arc<AtomicBool>,
}

impl Output {
    pub fn open(
        inputs: &Inputs,
        adapter: Arc<dyn MediaAdapter>,
        graph: &MediaGraph,
        tx: PipelineTx,
        stop: Arc<AtomicBool>,
    ) -> Result<Self, S2Error> {
        use SinkNode::*;
        let sink = inputs.sink;
        let format = match sink {
            Mp4 => S2OutputFormat::VideoMp4,
            Mp3 => S2OutputFormat::AudioMp3,
            Aac => S2OutputFormat::AudioAac,
            Wav => S2OutputFormat::AudioWav,
            Png => S2OutputFormat::ImagePng,
            Jpeg => S2OutputFormat::ImageJpeg,
            Mjpeg => S2OutputFormat::Wire(WireFormat::MultipartMixedReplace),
            Spectrum => S2OutputFormat::Wire(WireFormat::Ndjson),
        };
        let mut init = Vec::new();
        let mut names = Vec::new();
        let mut video = None;
        let mut video_config = None;
        let mut audio = None;
        let mut spectrum = None;
        let mut muxer = None;
        let ticks = (90_000 / inputs.fps.max(1)).max(1);
        if let Some(frame) = &inputs.preview {
            if sink == Mp4 {
                let settings = VideoEncodeOptions {
                    width: frame.width,
                    height: frame.height,
                    fps: inputs.fps,
                    hw: graph.hw,
                    bitrate_kbps: graph.bitrate_kbps,
                };
                let mut enc = adapter.open_h264_encoder_with_options(settings)?;
                let mut cfg = enc.track_config();
                if cfg.sps.is_empty() || cfg.pps.is_empty() {
                    // A lazy encoder needs a probe for the init segment. Isolate
                    // it so buffered probe pixels or references to them can never
                    // enter the stream, even if a backend ignores IDR requests.
                    enc.encode_rgb(
                        &vec![0; frame.rgb.len()],
                        frame.width,
                        frame.height,
                        ticks,
                        true,
                    )?;
                    cfg = enc.track_config();
                    drop(enc);
                    enc = adapter.open_h264_encoder_with_options(settings)?;
                }
                video_config = Some(cfg);
                names.push(enc.encoder_name().to_owned());
                video = Some(enc);
            } else {
                names.push(
                    encode_display_with_ladder(
                        adapter.as_ref(),
                        frame,
                        inputs.options,
                        format.prefers_jpeg(),
                    )
                    .encoder,
                );
            }
        }
        if let Some((rate, ch)) = inputs.audio {
            match sink {
                Wav => {
                    init = wav_streaming_header(rate, ch);
                    names.push("rust/wav".into())
                }
                Aac | Mp4 | Mp3 => {
                    let enc = if sink == Mp3 {
                        adapter.open_mp3_encoder(rate, ch)?
                    } else {
                        adapter.open_aac_encoder(rate, ch)?
                    };
                    names.push(enc.encoder_name().to_owned());
                    audio = Some(enc);
                }
                Spectrum => {
                    spectrum = Some(Box::new(SpectrumProcessor::new(Default::default())));
                    names.push("rust/spectrum".into());
                }
                _ => return Err(S2Error::Adapter("unexpected audio slot".into())),
            }
        }
        if sink == Mp4 {
            let mux = Fmp4Muxer::new(video_config, audio.as_ref().map(|a| a.track_config()))
                .map_err(S2Error::Adapter)?;
            init = mux.init_segment();
            muxer = Some(mux);
        }
        Ok(Self {
            sink,
            mime: if sink == Mjpeg {
                "multipart/x-mixed-replace; boundary=s2-frame"
            } else {
                format.as_mime()
            },
            encoder: names.join("+"),
            init,
            seq: 0,
            take: graph.take,
            adapter,
            options: inputs.options,
            audio,
            video,
            spectrum,
            muxer,
            last_video: None,
            default_ticks: ticks,
            tx,
            stop,
        })
    }
    pub fn done(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.take.is_some_and(|n| self.seq >= n as u64)
    }
    fn send(&mut self, bytes: Vec<u8>, is_keyframe: bool) {
        if bytes.is_empty() || self.done() {
            return;
        }
        self.seq += 1;
        if !self.tx.send_chunk(
            MediaPipelineChunk {
                bytes: Arc::new(bytes),
                is_keyframe,
                seq: self.seq,
                mime: self.mime,
                encoder: self.encoder.clone(),
            },
            &self.stop,
        ) {
            self.stop.store(true, Ordering::Release);
        }
    }
    pub fn error(&self, e: S2Error) {
        self.tx.send_err(e)
    }
    fn send_video(&mut self, chunk: EncodedVideoChunk) -> Result<(), S2Error> {
        let sample = Fmp4Sample {
            data: chunk.avcc,
            duration: chunk.duration_90k.max(1),
            is_sync: chunk.is_keyframe,
        };
        let bytes = self
            .muxer
            .as_mut()
            .expect("video implies MP4")
            .video_fragment(&[sample])
            .map_err(S2Error::Adapter)?;
        self.send(bytes, chunk.is_keyframe);
        Ok(())
    }
    fn send_audio(&mut self, frames: Vec<EncodedAudioChunk>) -> Result<(), S2Error> {
        if frames.is_empty() {
            return Ok(());
        }
        if let Some(mux) = &mut self.muxer {
            let samples = frames
                .into_iter()
                .map(|f| Fmp4Sample {
                    data: f.data,
                    duration: f.sample_count.max(1),
                    is_sync: true,
                })
                .collect::<Vec<_>>();
            let bytes = mux.audio_fragment(&samples).map_err(S2Error::Adapter)?;
            self.send(bytes, self.video.is_none());
        } else {
            let cfg = self.audio.as_ref().expect("encoded audio").track_config();
            for f in frames.into_iter().filter(|f| !f.data.is_empty()) {
                let bytes = if self.sink == SinkNode::Aac {
                    ensure_adts_frame(&f.data, cfg.sample_rate, cfg.channels)
                } else {
                    f.data
                };
                self.send(bytes, true);
            }
        }
        Ok(())
    }
    pub fn accept(&mut self, packet: Packet) -> Result<(), S2Error> {
        match packet {
            Packet::Audio(p) => {
                if let Some(encoder) = &mut self.audio {
                    let frames = encoder.encode_pcm(&p.pcm, 1.0)?;
                    self.send_audio(frames)?;
                } else if let Some(spectrum) = &mut self.spectrum {
                    let frame = spectrum.push_chunk_at(
                        &RawAudioChunk {
                            device_id: "pipeline".into(),
                            native_channels: p.channels as u8,
                            sample_rate_hz: p.sample_rate_hz,
                            samples: p.pcm.to_vec(),
                        },
                        p.pts_us / 1000,
                    );
                    let mut bytes =
                        serde_json::to_vec(&frame).map_err(|e| S2Error::Adapter(e.to_string()))?;
                    bytes.push(b'\n');
                    self.send(bytes, true)
                } else if self.sink == SinkNode::Wav {
                    self.send(f32_pcm_to_i16le_bytes(&p.pcm, 1.0), true)
                } else {
                    return Err(S2Error::Adapter("no audio encoder for this packet".into()));
                }
            }
            Packet::Video(p) => {
                if let Some(encoder) = &mut self.video {
                    let prev = self.last_video.replace(p.pts_us);
                    let ticks = prev
                        .and_then(|t| p.pts_us.checked_sub(t))
                        .filter(|dt| *dt > 0)
                        .map_or(self.default_ticks, |dt| {
                            (dt.saturating_mul(9) / 100).clamp(1, u32::MAX as u64) as u32
                        });
                    let force = p.keyframe_hint || prev.is_none();
                    let chunk = if p.width.is_multiple_of(2) && p.height.is_multiple_of(2) {
                        encoder.encode_rgb(&p.rgb, p.width, p.height, ticks, force)?
                    } else {
                        let even = ensure_even_rgb(raw(&p));
                        encoder.encode_rgb(&even.rgb, even.width, even.height, ticks, force)?
                    };
                    if let Some(chunk) = chunk {
                        self.send_video(chunk)?
                    }
                } else if matches!(self.sink, SinkNode::Jpeg | SinkNode::Png | SinkNode::Mjpeg) {
                    let image = encode_display_with_ladder(
                        self.adapter.as_ref(),
                        &raw(&p),
                        self.options,
                        self.sink != SinkNode::Png,
                    );
                    self.encoder = image.encoder;
                    if self.sink == SinkNode::Mjpeg {
                        let mut part = format!(
                            "--s2-frame\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-S2-Seq: {}\r\nX-S2-Width: {}\r\nX-S2-Height: {}\r\nX-S2-Motion: {:.4}\r\nX-S2-Luma: {:.4}\r\n\r\n",
                            image.mime, image.bytes.len(), self.seq + 1, p.width, p.height, p.motion, p.luma
                        ).into_bytes();
                        part.extend_from_slice(&image.bytes);
                        part.extend_from_slice(b"\r\n");
                        self.send(part, true)
                    } else {
                        self.send(image.bytes, true)
                    }
                } else {
                    return Err(S2Error::Adapter("no video encoder for this packet".into()));
                }
            }
            Packet::Control { .. } => {
                return Err(S2Error::Adapter("control reached a media sink".into()));
            }
        }
        Ok(())
    }
    pub fn finish(&mut self) -> Result<(), S2Error> {
        if let Some(enc) = &mut self.video {
            for frame in enc.flush()? {
                self.send_video(frame)?
            }
        }
        if let Some(enc) = &mut self.audio {
            let frames = enc.flush()?;
            self.send_audio(frames)?
        }
        Ok(())
    }
}
fn raw(p: &VideoPacket) -> RawDisplayImage {
    RawDisplayImage {
        monitor_id: String::new(),
        width: p.width,
        height: p.height,
        native_width: p.width,
        native_height: p.height,
        rgb: p.rgb.to_vec(),
    }
}
