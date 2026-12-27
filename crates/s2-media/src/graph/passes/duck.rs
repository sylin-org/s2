use super::*;
use linqr::prelude::*;
use linqr_stream::{SignalLatch, Signaled, SustainedTracker, with_signal};
use std::{sync::Arc, time::Duration};

/// One keyed episode. A nonmatch immediately re-arms the meter.
pub struct MeterPass {
    tracker: Option<SustainedTracker<(), AudioPacket>>,
    threshold: f32,
    active: bool,
}
impl MeterPass {
    pub fn new(threshold: f32, duration: Duration) -> Result<Self, S2Error> {
        if !threshold.is_finite() {
            return Err(invalid("invalid meter threshold"));
        }
        let tracker = if duration.is_zero() {
            None
        } else {
            Some(
                SustainedTracker::new(duration, 1, AudioPacket::rule(|p| p.rms_db > threshold))
                    .map_err(failure)?,
            )
        };
        Ok(Self {
            tracker,
            threshold,
            active: false,
        })
    }
}
impl MediaPass<AudioPacket> for MeterPass {
    type Output = bool;
    fn process(&mut self, p: AudioPacket) -> Result<bool, S2Error> {
        let hot = p.rms_db > self.threshold;
        if let Some(tracker) = &mut self.tracker {
            let at = timestamp(p.pts_us)?;
            tracker.push_arrival(at, (), p).map_err(failure)?;
            let fired = !tracker.advance_tick(at).map_err(failure)?.is_empty();
            self.active = hot && (self.active || fired);
        } else {
            self.active = hot
        }
        Ok(self.active)
    }
}

/// A control of 0 leaves gain at unity. A control of 1 requests the floor.
/// The envelope carries across blocks and advances once per interleaved frame.
pub struct DuckPass {
    floor: f64,
    attack: Duration,
    release: Duration,
    envelope: f64,
    latch: SignalLatch<AudioPacket, f32>,
}
impl DuckPass {
    pub fn new(floor_db: f32, attack: Duration, release: Duration) -> Result<Self, S2Error> {
        if !floor_db.is_finite() || floor_db > 0.0 || attack.is_zero() || release.is_zero() {
            return Err(invalid(
                "duck needs non-positive floor dB and positive time constants",
            ));
        }
        Ok(Self {
            floor: 10_f64.powf(f64::from(floor_db) / 20.0),
            attack,
            release,
            envelope: 1.0,
            latch: SignalLatch::new(0.0),
        })
    }
    pub(crate) fn gain_db(&self) -> f64 {
        20.0 * self.envelope.max(1e-12).log10()
    }
    pub fn update(&mut self, pts_us: u64, level: impl Into<f32>) -> Result<(), S2Error> {
        let level = level.into();
        if !level.is_finite() {
            return Err(invalid("invalid duck control"));
        }
        self.latch
            .update(timestamp(pts_us)?, level)
            .map_err(failure)
    }
    pub fn apply(&mut self, p: AudioPacket) -> Result<AudioPacket, S2Error> {
        let input = self
            .latch
            .attach(timestamp(p.pts_us)?, p)
            .map_err(failure)?;
        self.process(input)
    }
    pub fn controlled<V: Into<f32> + Clone>(
        self,
        packets: impl Stream<Item = AudioPacket>,
        signals: impl Stream<Item = V>,
    ) -> impl Stream<Item = Result<AudioPacket, S2Error>> {
        self.stream(with_signal(packets, signals.map(Into::into), 0.0))
    }
}
impl MediaPass<Signaled<AudioPacket, f32>> for DuckPass {
    type Output = AudioPacket;
    fn process(&mut self, input: Signaled<AudioPacket, f32>) -> Result<AudioPacket, S2Error> {
        let mut p = input.item;
        if !input.signal.is_finite()
            || p.sample_rate_hz == 0
            || p.channels == 0
            || !p.pcm.len().is_multiple_of(p.channels as usize)
        {
            return Err(invalid("invalid duck input"));
        }
        let target = 1.0 - (1.0 - self.floor) * f64::from(input.signal.clamp(0.0, 1.0));
        let tau = if target < self.envelope {
            self.attack
        } else {
            self.release
        };
        let alpha = -(-1.0 / (f64::from(p.sample_rate_hz) * tau.as_secs_f64())).exp_m1();
        if self.envelope == 1.0 && target == 1.0 {
            return Ok(p);
        }
        for frame in Arc::make_mut(&mut p.pcm).chunks_exact_mut(p.channels as usize) {
            self.envelope += (target - self.envelope) * alpha;
            for s in frame {
                *s *= self.envelope as f32;
            }
        }
        Ok(AudioPacket::new(
            p.pts_us,
            p.sample_rate_hz,
            p.channels,
            p.pcm,
        ))
    }
}
