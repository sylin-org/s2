use super::*;
use std::sync::Arc;

/// Align each input to the output format. Each batch shares a start time.
/// Missing tails contribute silence. Live sources queue excess frames upstream.
pub struct MixPass {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub gains: Vec<f32>,
}

pub(crate) fn align(p: AudioPacket, rate: u32, channels: u16) -> Result<AudioPacket, S2Error> {
    if !(1..=8).contains(&channels)
        || !(1..=64).contains(&p.channels)
        || !(8000..=384000).contains(&rate)
        || !(8000..=384000).contains(&p.sample_rate_hz)
        || !p.pcm.len().is_multiple_of(p.channels as usize)
    {
        return Err(invalid("invalid PCM block or output format"));
    }
    if p.sample_rate_hz == rate && p.channels == channels {
        return Ok(p);
    }
    let ch = usize::from(channels);
    let mut pcm = convert_interleaved_channels(&p.pcm, usize::from(p.channels), ch);
    if p.sample_rate_hz != rate {
        pcm = resample_interleaved_linear(&pcm, ch, p.sample_rate_hz, rate);
    }
    Ok(AudioPacket::new(p.pts_us, rate, channels, pcm.into()))
}

/// Preserve linear summation below the knee and approach full scale smoothly.
fn limit(x: f64) -> f32 {
    let a = x.abs();
    if a <= 0.9 {
        x as f32
    } else {
        (x.signum() * (0.9 + 0.1 * ((a - 0.9) * 10.0).tanh())) as f32
    }
}
impl MediaPass<Vec<AudioPacket>> for MixPass {
    type Output = AudioPacket;
    fn process(&mut self, inputs: Vec<AudioPacket>) -> Result<AudioPacket, S2Error> {
        if inputs.is_empty()
            || inputs.len() != self.gains.len()
            || !self.gains.iter().all(|x| x.is_finite())
        {
            return Err(invalid("mix needs one finite gain per input"));
        }
        let pts = inputs[0].pts_us;
        let mut sum = Vec::<f64>::new();
        for (packet, &gain) in inputs.into_iter().zip(&self.gains) {
            let packet = align(packet, self.sample_rate_hz, self.channels)?;
            sum.resize(sum.len().max(packet.pcm.len()), 0.0);
            for (s, &x) in sum.iter_mut().zip(packet.pcm.iter()) {
                if x.is_finite() {
                    *s += f64::from(x) * f64::from(gain);
                }
            }
        }
        Ok(AudioPacket::new(
            pts,
            self.sample_rate_hz,
            self.channels,
            sum.into_iter().map(limit).collect::<Arc<_>>(),
        ))
    }
}
pub(crate) fn convert_interleaved_channels(
    samples: &[f32],
    src_ch: usize,
    dst_ch: usize,
) -> Vec<f32> {
    let src_ch = src_ch.max(1);
    let dst_ch = dst_ch.max(1);
    if src_ch == dst_ch {
        return samples.to_vec();
    }
    let frames = samples.len() / src_ch;
    let mut out = Vec::with_capacity(frames * dst_ch);
    for frame in samples.chunks_exact(src_ch) {
        if dst_ch == 1 {
            let sum: f32 = frame.iter().copied().sum();
            out.push(sum / (src_ch as f32));
        } else if dst_ch == 2 {
            match src_ch {
                1 => {
                    out.push(frame[0]);
                    out.push(frame[0]);
                }
                4 => {
                    let l = (frame[0] + 0.707 * frame[2]) / 1.707;
                    let r = (frame[1] + 0.707 * frame[3]) / 1.707;
                    out.push(l);
                    out.push(r);
                }
                6 => {
                    let l = (frame[0] + 0.707 * frame[2] + 0.707 * frame[4]) / 2.414;
                    let r = (frame[1] + 0.707 * frame[2] + 0.707 * frame[5]) / 2.414;
                    out.push(l);
                    out.push(r);
                }
                8 => {
                    let l = (frame[0] + 0.707 * frame[2] + 0.5 * frame[4] + 0.5 * frame[6]) / 2.707;
                    let r = (frame[1] + 0.707 * frame[2] + 0.5 * frame[5] + 0.5 * frame[7]) / 2.707;
                    out.push(l);
                    out.push(r);
                }
                _ => {
                    out.push(frame[0]);
                    out.push(frame[1]);
                }
            }
        } else {
            for ch in 0..dst_ch {
                let s = if ch < src_ch {
                    frame[ch]
                } else if src_ch == 1 {
                    frame[0]
                } else {
                    0.0
                };
                out.push(s);
            }
        }
    }
    out
}

pub(crate) fn resample_interleaved_linear(
    samples: &[f32],
    channels: usize,
    src_rate: u32,
    dst_rate: u32,
) -> Vec<f32> {
    let ch = channels.max(1);
    if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 || samples.len() < ch {
        return samples.to_vec();
    }
    let src_frames = samples.len() / ch;
    let dst_frames = ((src_frames as u64) * u64::from(dst_rate))
        .div_ceil(u64::from(src_rate))
        .max(1) as usize;
    let ratio = (src_rate as f64) / (dst_rate as f64);
    let mut out = Vec::with_capacity(dst_frames * ch);
    for df in 0..dst_frames {
        let src_pos = (df as f64) * ratio;
        let i0 = (src_pos.floor() as usize).min(src_frames - 1);
        let i1 = (i0 + 1).min(src_frames - 1);
        let frac = (src_pos - (i0 as f64)) as f32;
        for c in 0..ch {
            let a = samples[i0 * ch + c];
            let b = samples[i1 * ch + c];
            out.push(a + (b - a) * frac);
        }
    }
    out
}
