use crate::*;

impl s2_engine::MediaAdapter for LinuxAdapter {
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
        let host = self.host_label();
        crate::audio::capture::start_audio_capture(
            &self.ns_cache,
            &host,
            device_key,
            direction,
            tx,
            stop,
        )
    }

    #[cfg(target_os = "linux")]
    fn open_display_session(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Option<Result<Box<dyn s2_engine::display::DisplayCaptureSession>, S2Error>> {
        desktop::wlroots_seat::open(monitor_key, opts)
    }

    fn capture_display_screenshot(
        &self,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
    ) -> Result<RawDisplayImage, S2Error> {
        let host = self.host_label();
        desktop::capture_display_screenshot(&self.ns_cache, &host, monitor_key, opts)
    }

    fn display_encoders(&self) -> Vec<String> {
        desktop::display_encoders(&self.helpers().display)
    }

    fn encode_display_image(
        &self,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
        prefer_jpeg: bool,
    ) -> Option<EncodedDisplayImage> {
        desktop::encode_display_image(&self.helpers().display, img, opts, prefer_jpeg)
    }

    fn media_codecs(&self) -> Vec<String> {
        media::media_codecs(&self.helpers().media)
    }

    fn decode_image_file(&self, path: &str) -> Result<RawDisplayImage, S2Error> {
        let host = self.host_label();
        media::decode_image_file(&self.helpers().media, &host, path)
    }

    fn open_h264_encoder(
        &self,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_h264_encoder(&self.helpers().media, &host, width, height, fps)
    }

    fn open_h264_encoder_with_options(
        &self,
        opts: VideoEncodeOptions,
    ) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_h264_encoder_with_options(&self.helpers().media, &host, opts)
    }

    fn probe_media_file(&self, path: &str) -> Result<MediaFileProbe, S2Error> {
        let host = self.host_label();
        media::probe_media_file(&self.helpers().media, &host, path)
    }

    fn open_media_file(
        &self,
        opts: MediaFileOpenOptions,
    ) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
        let host = self.host_label();
        media::open_media_file(&self.helpers().media, &host, opts)
    }

    fn open_aac_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_aac_encoder(&self.helpers().media, &host, sample_rate, channels)
    }

    fn open_mp3_encoder(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
        let host = self.host_label();
        media::open_mp3_encoder(&self.helpers().media, &host, sample_rate, channels)
    }
}
