use super::*;

// ============================================================================
// Media Encoder Session Traits (Implemented by Platform Adapters)
// ============================================================================

/// Encoded H.264 video access unit in AVCC length-prefixed format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedVideoChunk {
    pub avcc: Vec<u8>,
    pub is_keyframe: bool,
    pub duration_90k: u32,
}

/// Stateful hardware/OS video encoder session (e.g. Windows Media Foundation H.264 MFT).
pub trait VideoEncoderSession: Send {
    fn encoder_name(&self) -> &'static str;
    fn track_config(&self) -> H264TrackConfig;
    fn encode_rgb(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        duration_90k: u32,
        force_keyframe: bool,
    ) -> Result<Option<EncodedVideoChunk>, S2Error>;
    fn flush(&mut self) -> Result<Vec<EncodedVideoChunk>, S2Error> {
        Ok(Vec::new())
    }
}

/// Encoded audio frame chunk (raw AAC-LC access unit or MP3 frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedAudioChunk {
    pub data: Vec<u8>,
    pub sample_count: u32,
}

/// Stateful hardware/OS audio encoder session (e.g. Windows MFT AAC / ffmpeg MP3).
pub trait AudioEncoderSession: Send {
    fn encoder_name(&self) -> &'static str;
    fn track_config(&self) -> AacTrackConfig;
    fn encode_pcm(
        &mut self,
        interleaved_f32: &[f32],
        gain: f32,
    ) -> Result<Vec<EncodedAudioChunk>, S2Error>;
    fn flush(&mut self) -> Result<Vec<EncodedAudioChunk>, S2Error> {
        Ok(Vec::new())
    }
}
