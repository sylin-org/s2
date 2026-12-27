use super::*;
use std::sync::Arc;

pub struct GainPass(pub f32);
impl MediaPass<AudioPacket> for GainPass {
    type Output = AudioPacket;
    fn process(&mut self, mut p: AudioPacket) -> Result<AudioPacket, S2Error> {
        if !self.0.is_finite() {
            return Err(invalid("gain must be finite"));
        }
        if self.0 == 1.0 {
            return Ok(p);
        }
        for x in Arc::make_mut(&mut p.pcm) {
            *x = if x.is_finite() {
                (*x * self.0).clamp(-1.0, 1.0)
            } else {
                0.0
            };
        }
        Ok(AudioPacket::new(
            p.pts_us,
            p.sample_rate_hz,
            p.channels,
            p.pcm,
        ))
    }
}
