use super::*;

impl s2_engine::MediaAdapter for WindowsAdapter {
    fn media_host(&self) -> String {
        self.info().adapter_id
    }
    fn start_audio_capture(
        &self,
        device_key: Option<&str>,
        direction: AudioDirection,
        tx: broadcast::Sender<Arc<RawAudioChunk>>,
        stop: Arc<AtomicBool>,
    ) -> Result<(AudioCaptureInfo, JoinHandle<()>), S2Error> {
        audio::start_audio_capture(device_key, direction, tx, stop)
    }

    fn open_display_session(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Option<Result<Box<dyn DisplayCaptureSession>, S2Error>> {
        Some(display::open_display_session(monitor_key, opts))
    }

    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        display::capture_display_screenshot(monitor_key, opts)
    }

    fn display_encoders(&self) -> Vec<String> {
        vec![
            "windows/wic-png".into(),
            "windows/wic-jpeg".into(),
            "rust/deflate-png".into(),
            "rust/raw-png".into(),
        ]
    }

    fn encode_display_image(
        &self,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
        prefer_jpeg: bool,
    ) -> Option<EncodedDisplayImage> {
        display::encode_with_wic(img, opts, prefer_jpeg)
    }

    fn media_codecs(&self) -> Vec<String> {
        let mut codecs: Vec<String> = media::probe_windows_hw_h264_mfts()
            .iter()
            .map(|&name| name.to_owned())
            .collect();
        codecs.extend([
            "windows/mf-h264".into(),
            "windows/mf-aac".into(),
            "windows/mf-source-reader".into(),
            "windows/wic-decode".into(),
            "rust/fmp4-muxer".into(),
            "rust/wav".into(),
        ]);
        if media::is_ffmpeg_available() {
            codecs.push("ffmpeg/mp3".into());
        }
        codecs
    }

    fn decode_image_file(&self, path: &str) -> Result<RawDisplayImage, S2Error> {
        let normalized = s2_engine::pipeline::normalize_file_path(path);
        if normalized.to_ascii_lowercase().ends_with(".ppm") {
            return s2_engine::pipeline::decode_ppm_p6_file(&normalized);
        }
        display::decode_image_file_with_wic(&normalized)
    }

    fn open_h264_encoder(
        &self,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        self.open_h264_encoder_with_options(VideoEncodeOptions {
            width,
            height,
            fps,
            bitrate_kbps: None,
            hw: HardwareAccel::Auto,
        })
    }

    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        media::open_h264_encoder_with_options(opts)
    }

    fn probe_media_file(&self, path: &str) -> Result<MediaFileProbe, S2Error> {
        media::probe_media_file(path)
    }

    fn open_media_file(
        &self,
        opts: MediaFileOpenOptions,
    ) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
        media::open_media_file(opts)
    }

    fn open_aac_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        media::open_aac_encoder(sample_rate, channels)
    }

    fn open_mp3_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        media::open_mp3_encoder(sample_rate, channels)
    }
}
