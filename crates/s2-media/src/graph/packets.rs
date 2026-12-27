use linqr::prelude::*;
use std::sync::Arc;

/// Interleaved samples. Metadata describes the entire block, in dBFS.
#[derive(Queryable, Clone, Debug)]
pub struct AudioPacket {
    pub pts_us: u64,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub rms_db: f32,
    pub peak_db: f32,
    pub speaking: bool,
    #[linqr(ignore)]
    pub pcm: Arc<[f32]>,
}

impl AudioPacket {
    /// Silence has a finite floor for ordered comparisons. Speaking is a
    /// level gate, not a speech classifier.
    pub fn new(pts_us: u64, sample_rate_hz: u32, channels: u16, pcm: Arc<[f32]>) -> Self {
        let mut energy = 0.0;
        let mut peak = 0.0_f64;
        for &sample in pcm.iter().filter(|x| x.is_finite()) {
            let sample = f64::from(sample);
            energy += sample * sample;
            peak = peak.max(sample.abs());
        }
        let db = |v: f64| (20.0 * v.max(1e-6).log10()) as f32;
        let rms_db = db((energy / pcm.len().max(1) as f64).sqrt());
        Self {
            pts_us,
            sample_rate_hz,
            channels,
            rms_db,
            peak_db: db(peak),
            speaking: rms_db >= -40.0,
            pcm,
        }
    }
}

#[derive(Queryable, Clone, Debug)]
pub struct VideoPacket {
    pub pts_us: u64,
    pub width: u32,
    pub height: u32,
    pub motion: f32,
    pub luma: f32,
    pub keyframe_hint: bool,
    #[linqr(ignore)]
    pub rgb: Arc<[u8]>,
}
