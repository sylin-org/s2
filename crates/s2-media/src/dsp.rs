use crate::adapter::{MediaAdapter, S2Error};
use s2_spec::{AudioChannelLayout, AudioDirection, AudioSpectrumFrame, SpectrumOptions};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// Fixed radix-2 FFT window length used across all spectrum processors.
pub const FFT_SIZE: usize = 512;

/// Interleaved float32 PCM chunk emitted by an OS audio capture tap.
#[derive(Clone, Debug)]
pub struct RawAudioChunk {
    pub device_id: String,
    pub sample_rate_hz: u32,
    pub native_channels: u8,
    /// Interleaved float32 PCM samples (`frames * native_channels`).
    pub samples: Vec<f32>,
}

/// Metadata describing an active OS audio capture stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioCaptureInfo {
    pub device_id: String,
    pub sample_rate_hz: u32,
    pub native_channels: u8,
}

#[inline]
fn round3(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * 1000.0).round() / 1000.0
}

#[inline]
fn magnitude_to_perceptual_unit(mag: f64) -> f64 {
    if !mag.is_finite() || mag <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * mag.log10();
    let norm = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    round3(norm)
}

struct FftTables {
    hann: [f64; FFT_SIZE],
    twiddle_re: Vec<f64>,
    twiddle_im: Vec<f64>,
    stage_offsets: [usize; 9],
}

fn fft_tables() -> &'static FftTables {
    static TABLES: OnceLock<FftTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut hann = [0.0_f64; FFT_SIZE];
        let denom = (FFT_SIZE - 1) as f64;
        for (i, slot) in hann.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (2.0 * PI * (i as f64) / denom).cos());
        }

        let mut twiddle_re = Vec::with_capacity(FFT_SIZE);
        let mut twiddle_im = Vec::with_capacity(FFT_SIZE);
        let mut stage_offsets = [0usize; 9];
        let mut stage_idx = 0usize;
        let mut size = 2usize;
        while size <= FFT_SIZE {
            let half = size / 2;
            stage_offsets[stage_idx] = twiddle_re.len();
            let angle_step = -2.0 * PI / (size as f64);
            for k in 0..half {
                let angle = angle_step * (k as f64);
                twiddle_re.push(angle.cos());
                twiddle_im.push(angle.sin());
            }
            size <<= 1;
            stage_idx += 1;
        }

        FftTables {
            hann,
            twiddle_re,
            twiddle_im,
            stage_offsets,
        }
    })
}

/// Pure-Rust 512-point Hann-windowed iterative radix-2 Cooley-Tukey FFT.
///
/// Uses precomputed Hann window and twiddle tables (`OnceLock`) for zero runtime trig calls.
/// Returns single-sided normalized amplitudes for bins `0..256` where a full-scale (`1.0`)
/// pure sine wave yields magnitude `~1.0` at its frequency bin.
pub fn fft_512_magnitudes(samples: &[f32]) -> [f64; 256] {
    let tables = fft_tables();
    let mut re = [0.0_f64; FFT_SIZE];
    let mut im = [0.0_f64; FFT_SIZE];

    let start_offset = samples.len().saturating_sub(FFT_SIZE);
    let slice = &samples[start_offset..];
    let pad = FFT_SIZE.saturating_sub(slice.len());

    // Apply precomputed Hann window and place directly in bit-reversed order (9-bit reversal for N=512).
    for (i, &sample) in slice.iter().enumerate() {
        let idx = pad + i;
        let rev = ((idx as u16).reverse_bits() >> 7) as usize;
        re[rev] = f64::from(sample) * tables.hann[idx];
    }

    // Iterative radix-2 decimation-in-time butterflies using precomputed twiddle factors.
    let mut stage_idx = 0usize;
    let mut size = 2usize;
    while size <= FFT_SIZE {
        let half = size / 2;
        let tw_base = tables.stage_offsets[stage_idx];
        let mut block_start = 0usize;
        while block_start < FFT_SIZE {
            for k in 0..half {
                let wr = tables.twiddle_re[tw_base + k];
                let wi = tables.twiddle_im[tw_base + k];

                let even = block_start + k;
                let odd = even + half;

                let tr = wr * re[odd] - wi * im[odd];
                let ti = wr * im[odd] + wi * re[odd];

                re[odd] = re[even] - tr;
                im[odd] = im[even] - ti;
                re[even] += tr;
                im[even] += ti;
            }
            block_start += size;
        }
        size <<= 1;
        stage_idx += 1;
    }

    // Hann coherent gain is 0.5; single-sided scale is N/4 = 128.0 for k > 0, N/2 = 256.0 for DC.
    let mut mags = [0.0_f64; 256];
    mags[0] = re[0].hypot(im[0]) / 256.0;
    for k in 1..256 {
        mags[k] = re[k].hypot(im[k]) / 128.0;
    }
    mags
}

fn peak_magnitude_in_hz_range(
    mags: &[f64; 256],
    sample_rate_hz: u32,
    lo_hz: f64,
    hi_hz: f64,
) -> f64 {
    let sr = f64::from(sample_rate_hz.max(8_000));
    let bin_hz = sr / (FFT_SIZE as f64);
    let lo_f = (lo_hz / bin_hz).clamp(1.0, 255.0);
    let hi_f = (hi_hz / bin_hz).clamp(lo_f, 255.0);

    if (hi_f - lo_f) < 1.0 {
        let mid_f = ((lo_hz * hi_hz).sqrt() / bin_hz).clamp(1.0, 255.0);
        let i0 = mid_f.floor() as usize;
        let i1 = (i0 + 1).min(255);
        let frac = mid_f - (i0 as f64);
        return mags[i0] * (1.0 - frac) + mags[i1] * frac;
    }

    let lo_idx = (lo_f.floor() as usize).clamp(1, 255);
    let hi_idx = (hi_f.ceil() as usize).clamp(lo_idx, 255);
    let mut peak = 0.0_f64;
    for &m in &mags[lo_idx..=hi_idx] {
        if m > peak {
            peak = m;
        }
    }
    peak
}

/// Maps 256 FFT magnitude bins logarithmically from `40 Hz..16 kHz` into `bins` perceptual bands
/// scaled via a smooth `-60 dB..0 dB` curve (`0.0..=1.0`, rounded to 3 decimals).
pub fn quantize_magnitudes(mags: &[f64; 256], sample_rate_hz: u32, bins: u8) -> Vec<f64> {
    let count = usize::from(bins.max(1));
    let sr = f64::from(sample_rate_hz.max(8_000));
    let f_min = 40.0_f64;
    let f_max = (sr * 0.5).clamp(80.0, 16_000.0);
    let ratio = f_max / f_min;

    let mut out = Vec::with_capacity(count);
    for b in 0..count {
        let lo_hz = f_min * ratio.powf((b as f64) / (count as f64));
        let hi_hz = f_min * ratio.powf(((b + 1) as f64) / (count as f64));
        let mag = peak_magnitude_in_hz_range(mags, sample_rate_hz, lo_hz, hi_hz);
        out.push(magnitude_to_perceptual_unit(mag));
    }
    out
}

/// Computes `(bass, mid, treble, centroid_hz)` from single-sided FFT magnitudes.
pub fn compute_spectral_summary(mags: &[f64; 256], sample_rate_hz: u32) -> (f64, f64, f64, u32) {
    let sr = f64::from(sample_rate_hz.max(8_000));
    let bin_hz = sr / (FFT_SIZE as f64);

    let bass = magnitude_to_perceptual_unit(peak_magnitude_in_hz_range(
        mags,
        sample_rate_hz,
        40.0,
        250.0,
    ));
    let mid = magnitude_to_perceptual_unit(peak_magnitude_in_hz_range(
        mags,
        sample_rate_hz,
        250.0,
        2_000.0,
    ));
    let treble = magnitude_to_perceptual_unit(peak_magnitude_in_hz_range(
        mags,
        sample_rate_hz,
        2_000.0,
        16_000.0,
    ));

    let mut weighted_sum = 0.0_f64;
    let mut power_sum = 0.0_f64;
    for (k, &m) in mags.iter().enumerate().skip(1) {
        let p = m * m;
        weighted_sum += (k as f64) * bin_hz * p;
        power_sum += p;
    }

    let centroid_hz = if power_sum > 1e-10 {
        (weighted_sum / power_sum).round().clamp(0.0, sr * 0.5) as u32
    } else {
        0
    };

    (bass, mid, treble, centroid_hz)
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// Lightweight rolling bass energy-flux beat onset detector with a ~180ms refractory cooldown.
#[derive(Clone, Debug)]
pub struct BeatDetector {
    avg_bass: f64,
    prev_bass: f64,
    last_beat_ms: Option<u64>,
    cooldown_ms: u64,
    initialized: bool,
}

impl Default for BeatDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl BeatDetector {
    pub fn new() -> Self {
        Self {
            avg_bass: 0.0,
            prev_bass: 0.0,
            last_beat_ms: None,
            cooldown_ms: 180,
            initialized: false,
        }
    }

    /// Updates beat detection using the current wall-clock timestamp.
    pub fn update(&mut self, bass_energy: f64, rms: f64) -> bool {
        self.update_at(bass_energy, rms, now_epoch_ms())
    }

    /// Updates beat detection using an explicit epoch millisecond timestamp (deterministic for tests).
    pub fn update_at(&mut self, bass_energy: f64, rms: f64, now_ms: u64) -> bool {
        let bass = bass_energy.clamp(0.0, 1.0);
        let energy = rms.clamp(0.0, 1.0);

        if !self.initialized {
            self.initialized = true;
            self.avg_bass = bass;
            self.prev_bass = bass;
            return false;
        }

        let flux = (bass - self.prev_bass).max(0.0);
        let cooldown_ok = self
            .last_beat_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= self.cooldown_ms);

        let triggered = cooldown_ok
            && bass >= 0.18
            && energy >= 0.02
            && flux >= 0.08
            && bass > (self.avg_bass * 1.35 + 0.05);

        if triggered {
            self.last_beat_ms = Some(now_ms);
        }

        self.prev_bass = bass;
        // Exponential moving average tracks ambient bass floor smoothly.
        self.avg_bass = self.avg_bass * 0.88 + bass * 0.12;
        triggered
    }
}

fn push_ring(ring: &mut VecDeque<f32>, sample: f32) {
    if ring.len() >= FFT_SIZE {
        ring.pop_front();
    }
    ring.push_back(sample);
}

fn ring_to_array(ring: &VecDeque<f32>) -> [f32; FFT_SIZE] {
    let mut buf = [0.0_f32; FFT_SIZE];
    let pad = FFT_SIZE.saturating_sub(ring.len());
    for (i, &s) in ring.iter().enumerate() {
        if pad + i < FFT_SIZE {
            buf[pad + i] = s;
        }
    }
    buf
}

fn downmix_frame_to_mono(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum: f32 = frame.iter().copied().sum();
    sum / (frame.len() as f32)
}

fn downmix_frame_to_stereo(frame: &[f32]) -> [f32; 2] {
    match frame.len() {
        0 => [0.0, 0.0],
        1 => [frame[0], frame[0]],
        2 => [frame[0], frame[1]],
        4 => {
            // Quad: FL, FR, RL, RR
            let l = (frame[0] + 0.707 * frame[2]) / 1.707;
            let r = (frame[1] + 0.707 * frame[3]) / 1.707;
            [l, r]
        }
        6 => {
            // 5.1: FL, FR, FC, LFE, RL, RR (ITU-R BS.775)
            let l = (frame[0] + 0.707 * frame[2] + 0.707 * frame[4]) / 2.414;
            let r = (frame[1] + 0.707 * frame[2] + 0.707 * frame[5]) / 2.414;
            [l, r]
        }
        8 => {
            // 7.1: FL, FR, FC, LFE, RL, RR, SL, SR
            let l = (frame[0] + 0.707 * frame[2] + 0.5 * frame[4] + 0.5 * frame[6]) / 2.707;
            let r = (frame[1] + 0.707 * frame[2] + 0.5 * frame[5] + 0.5 * frame[7]) / 2.707;
            [l, r]
        }
        _ => {
            let mut l_sum = 0.0_f32;
            let mut l_cnt = 0usize;
            let mut r_sum = 0.0_f32;
            let mut r_cnt = 0usize;
            for (idx, &s) in frame.iter().enumerate() {
                if idx % 2 == 0 {
                    l_sum += s;
                    l_cnt += 1;
                } else {
                    r_sum += s;
                    r_cnt += 1;
                }
            }
            let l = if l_cnt > 0 {
                l_sum / (l_cnt as f32)
            } else {
                0.0
            };
            let r = if r_cnt > 0 { r_sum / (r_cnt as f32) } else { l };
            [l, r]
        }
    }
}

fn map_frame_to_target(frame: &[f32], target_channels: usize, out: &mut Vec<f32>) {
    out.clear();
    if target_channels == 1 {
        out.push(downmix_frame_to_mono(frame));
        return;
    }
    if target_channels == 2 {
        let [l, r] = downmix_frame_to_stereo(frame);
        out.push(l);
        out.push(r);
        return;
    }

    for ch in 0..target_channels {
        let val = if ch < frame.len() {
            frame[ch]
        } else if frame.len() == 1 {
            frame[0]
        } else if frame.len() == 2 {
            // Up-map stereo cleanly to surround channels (FL/RL/SL <- L, FR/RR/SR <- R, FC/LFE <- mid)
            match (target_channels, ch) {
                (4, 2) => frame[0],
                (4, 3) => frame[1],
                (6 | 8, 2 | 3) => 0.5 * (frame[0] + frame[1]),
                (6 | 8, 4 | 6) => frame[0],
                (6 | 8, 5 | 7) => frame[1],
                _ => 0.0,
            }
        } else {
            0.0
        };
        out.push(val);
    }
}

/// Stateful per-subscriber FFT spectrum processor holding sliding 512-sample ring buffers per channel.
#[derive(Clone, Debug)]
pub struct SpectrumProcessor {
    options: SpectrumOptions,
    mono_ring: VecDeque<f32>,
    channel_rings: Vec<VecDeque<f32>>,
    beat_detector: BeatDetector,
    scratch: Vec<f32>,
}

impl SpectrumProcessor {
    pub fn new(options: SpectrumOptions) -> Self {
        Self {
            options,
            mono_ring: VecDeque::with_capacity(FFT_SIZE),
            channel_rings: Vec::new(),
            beat_detector: BeatDetector::new(),
            scratch: Vec::with_capacity(8),
        }
    }

    pub fn options(&self) -> SpectrumOptions {
        self.options
    }

    /// Processes an incoming interleaved [`RawAudioChunk`] and emits a quantized [`AudioSpectrumFrame`].
    pub fn push_chunk(&mut self, chunk: &RawAudioChunk) -> AudioSpectrumFrame {
        self.push_chunk_at(chunk, now_epoch_ms())
    }

    /// Deterministic timestamp variant of [`Self::push_chunk`] for unit tests.
    pub fn push_chunk_at(&mut self, chunk: &RawAudioChunk, ts_ms: u64) -> AudioSpectrumFrame {
        let native_ch = usize::from(chunk.native_channels.max(1));
        let target_ch = self
            .options
            .layout
            .channel_count()
            .unwrap_or(native_ch)
            .max(1);

        if self.channel_rings.len() != target_ch {
            self.channel_rings = (0..target_ch)
                .map(|_| VecDeque::with_capacity(FFT_SIZE))
                .collect();
        }

        let mut rms_acc = 0.0_f64;
        let mut peak = 0.0_f64;
        let mut frame_count = 0usize;

        for frame in chunk.samples.chunks_exact(native_ch) {
            let mono = downmix_frame_to_mono(frame);
            push_ring(&mut self.mono_ring, mono);

            let m = f64::from(mono);
            rms_acc += m * m;
            let abs = frame
                .iter()
                .map(|s| f64::from(s.abs()))
                .fold(0.0_f64, f64::max);
            if abs > peak {
                peak = abs;
            }
            frame_count += 1;

            if target_ch > 1 {
                map_frame_to_target(frame, target_ch, &mut self.scratch);
                for (ring, &val) in self.channel_rings.iter_mut().zip(self.scratch.iter()) {
                    push_ring(ring, val);
                }
            }
        }

        let mono_buf = ring_to_array(&self.mono_ring);
        let mono_mags = fft_512_magnitudes(&mono_buf);
        let bands = quantize_magnitudes(&mono_mags, chunk.sample_rate_hz, self.options.bins);
        let (bass, mid, treble, centroid_hz) =
            compute_spectral_summary(&mono_mags, chunk.sample_rate_hz);

        let rms = if frame_count > 0 {
            round3((rms_acc / (frame_count as f64)).sqrt().clamp(0.0, 1.0))
        } else {
            let mut acc = 0.0_f64;
            for &s in &mono_buf {
                let f = f64::from(s);
                acc += f * f;
            }
            round3((acc / (FFT_SIZE as f64)).sqrt().clamp(0.0, 1.0))
        };
        let peak = round3(peak.clamp(0.0, 1.0));
        let beat = self.beat_detector.update_at(bass, rms, ts_ms);

        let labels = AudioChannelLayout::labels_for_count(target_ch);
        let mut channels = BTreeMap::new();
        if target_ch == 1 {
            let label = labels.first().copied().unwrap_or("mono");
            channels.insert(label.to_owned(), bands.clone());
        } else {
            for (ring, label) in self.channel_rings.iter().zip(labels) {
                let buf = ring_to_array(ring);
                let mags = fft_512_magnitudes(&buf);
                let ch_bands = quantize_magnitudes(&mags, chunk.sample_rate_hz, self.options.bins);
                channels.insert(label.to_owned(), ch_bands);
            }
        }

        let layout_label = match self.options.layout {
            AudioChannelLayout::Native => {
                AudioChannelLayout::from_channel_count(target_ch.min(255) as u8).as_str()
            }
            explicit => explicit.as_str(),
        };

        AudioSpectrumFrame {
            device_id: chunk.device_id.clone(),
            ts_ms,
            layout: layout_label.to_owned(),
            bins: self.options.bins,
            bands,
            channels,
            rms,
            peak,
            bass,
            mid,
            treble,
            centroid_hz,
            beat,
        }
    }
}

/// Shared upstream FFT result computed once per active OS capture tap and fanned out
/// to all subscribers with zero per-subscriber FFT work.
#[derive(Clone, Debug)]
pub struct AnalyzedAudioFrame {
    pub device_id: String,
    pub sample_rate_hz: u32,
    pub native_channels: u8,
    pub ts_ms: u64,
    pub mono_mags: [f64; 256],
    pub native_mags: Vec<[f64; 256]>,
    pub rms: f64,
    pub peak: f64,
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    pub centroid_hz: u32,
    pub beat: bool,
}

impl AnalyzedAudioFrame {
    /// Projects this pre-computed FFT frame into any subscriber's `(layout, bins)` without
    /// running another FFT.
    pub fn project(&self, options: SpectrumOptions) -> AudioSpectrumFrame {
        let native_ch = usize::from(self.native_channels.max(1));
        let target_ch = options.layout.channel_count().unwrap_or(native_ch).max(1);
        let bands = quantize_magnitudes(&self.mono_mags, self.sample_rate_hz, options.bins);

        let labels = AudioChannelLayout::labels_for_count(target_ch);
        let mut channels = BTreeMap::new();
        if target_ch == 1 {
            let label = labels.first().copied().unwrap_or("mono");
            channels.insert(label.to_owned(), bands.clone());
        } else if target_ch == self.native_mags.len() {
            for (mags, label) in self.native_mags.iter().zip(labels) {
                channels.insert(
                    label.to_owned(),
                    quantize_magnitudes(mags, self.sample_rate_hz, options.bins),
                );
            }
        } else if target_ch == 2 && self.native_mags.len() >= 2 {
            let mut l_mags = [0.0_f64; 256];
            let mut r_mags = [0.0_f64; 256];
            for k in 0..256 {
                let mut l_sum = 0.0;
                let mut l_cnt = 0usize;
                let mut r_sum = 0.0;
                let mut r_cnt = 0usize;
                for (ch_idx, ch_mags) in self.native_mags.iter().enumerate() {
                    if ch_idx % 2 == 0 {
                        l_sum += ch_mags[k];
                        l_cnt += 1;
                    } else {
                        r_sum += ch_mags[k];
                        r_cnt += 1;
                    }
                }
                l_mags[k] = if l_cnt > 0 {
                    l_sum / (l_cnt as f64)
                } else {
                    self.mono_mags[k]
                };
                r_mags[k] = if r_cnt > 0 {
                    r_sum / (r_cnt as f64)
                } else {
                    l_mags[k]
                };
            }
            channels.insert(
                "left".to_owned(),
                quantize_magnitudes(&l_mags, self.sample_rate_hz, options.bins),
            );
            channels.insert(
                "right".to_owned(),
                quantize_magnitudes(&r_mags, self.sample_rate_hz, options.bins),
            );
        } else {
            for (idx, label) in labels.into_iter().enumerate() {
                let src = self
                    .native_mags
                    .get(idx)
                    .or_else(|| self.native_mags.first())
                    .unwrap_or(&self.mono_mags);
                channels.insert(
                    label.to_owned(),
                    quantize_magnitudes(src, self.sample_rate_hz, options.bins),
                );
            }
        }

        let layout_label = match options.layout {
            AudioChannelLayout::Native => {
                AudioChannelLayout::from_channel_count(target_ch.min(255) as u8).as_str()
            }
            explicit => explicit.as_str(),
        };

        AudioSpectrumFrame {
            device_id: self.device_id.clone(),
            ts_ms: self.ts_ms,
            layout: layout_label.to_owned(),
            bins: options.bins,
            bands,
            channels,
            rms: self.rms,
            peak: self.peak,
            bass: self.bass,
            mid: self.mid,
            treble: self.treble,
            centroid_hz: self.centroid_hz,
            beat: self.beat,
        }
    }
}

struct SharedTapAnalyzer {
    mono_ring: VecDeque<f32>,
    channel_rings: Vec<VecDeque<f32>>,
    beat_detector: BeatDetector,
}

impl SharedTapAnalyzer {
    fn new() -> Self {
        Self {
            mono_ring: VecDeque::with_capacity(FFT_SIZE),
            channel_rings: Vec::new(),
            beat_detector: BeatDetector::new(),
        }
    }

    fn analyze(&mut self, chunk: &RawAudioChunk) -> AnalyzedAudioFrame {
        let native_ch = usize::from(chunk.native_channels.max(1));
        if self.channel_rings.len() != native_ch {
            self.channel_rings = (0..native_ch)
                .map(|_| VecDeque::with_capacity(FFT_SIZE))
                .collect();
        }

        let mut rms_acc = 0.0_f64;
        let mut peak = 0.0_f64;
        let mut frame_count = 0usize;

        for frame in chunk.samples.chunks_exact(native_ch) {
            let mono = downmix_frame_to_mono(frame);
            push_ring(&mut self.mono_ring, mono);
            let m = f64::from(mono);
            rms_acc += m * m;
            let abs = frame
                .iter()
                .map(|s| f64::from(s.abs()))
                .fold(0.0_f64, f64::max);
            if abs > peak {
                peak = abs;
            }
            frame_count += 1;

            if native_ch > 1 {
                for (ring, &val) in self.channel_rings.iter_mut().zip(frame.iter()) {
                    push_ring(ring, val);
                }
            }
        }

        let mono_buf = ring_to_array(&self.mono_ring);
        let mono_mags = fft_512_magnitudes(&mono_buf);
        let (bass, mid, treble, centroid_hz) =
            compute_spectral_summary(&mono_mags, chunk.sample_rate_hz);

        let rms = if frame_count > 0 {
            round3((rms_acc / (frame_count as f64)).sqrt().clamp(0.0, 1.0))
        } else {
            let mut acc = 0.0_f64;
            for &s in &mono_buf {
                let f = f64::from(s);
                acc += f * f;
            }
            round3((acc / (FFT_SIZE as f64)).sqrt().clamp(0.0, 1.0))
        };
        let peak = round3(peak.clamp(0.0, 1.0));
        let ts_ms = now_epoch_ms();
        let beat = self.beat_detector.update_at(bass, rms, ts_ms);

        let native_mags = if native_ch == 1 {
            vec![mono_mags]
        } else {
            self.channel_rings
                .iter()
                .map(|ring| fft_512_magnitudes(&ring_to_array(ring)))
                .collect()
        };

        AnalyzedAudioFrame {
            device_id: chunk.device_id.clone(),
            sample_rate_hz: chunk.sample_rate_hz,
            native_channels: chunk.native_channels,
            ts_ms,
            mono_mags,
            native_mags,
            rms,
            peak,
            bass,
            mid,
            treble,
            centroid_hz,
            beat,
        }
    }
}

/// Lookup key identifying a shared OS audio capture tap (`(normalized_device_key, direction)`).
pub type TapKey = (Option<String>, AudioDirection);

const AUDIO_REATTACH_MAX_ATTEMPTS: usize = 5;
const AUDIO_REATTACH_BACKOFF: Duration = Duration::from_millis(250);
const AUDIO_REATTACH_POLL_STEP: Duration = Duration::from_millis(25);

/// Returns `true` when an audio capture error looks transient and recoverable via re-attach
/// (e.g. Bluetooth headset disconnect, default endpoint switch, `AUDCLNT_E_DEVICE_INVALIDATED`,
/// or `pw-record`/`parec` broken pipe / EOF).
pub fn is_recoverable_audio_error(err: &S2Error) -> bool {
    match err {
        S2Error::CapabilityUnavailable { .. } | S2Error::PolicyDenied(_) => false,
        S2Error::NotFound { .. } => true,
        other => {
            let msg = other.to_string().to_ascii_lowercase();
            if msg.contains("permission denied")
                || msg.contains("access denied")
                || msg.contains("not supported")
                || msg.contains("unauthorized")
            {
                return false;
            }
            msg.contains("invalidated")
                || msg.contains("disconnected")
                || msg.contains("re-attach")
                || msg.contains("reattach")
                || msg.contains("endpoint")
                || msg.contains("broken pipe")
                || msg.contains("eof")
                || msg.contains("device")
                || msg.contains("not found")
                || msg.contains("busy")
        }
    }
}

fn sleep_interruptible(total: Duration, step: Duration, stop: &AtomicBool) -> bool {
    let mut remaining = total;
    while !remaining.is_zero() {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let nap = remaining.min(step);
        std::thread::sleep(nap);
        remaining = remaining.saturating_sub(nap);
    }
    !stop.load(Ordering::Relaxed)
}

struct TapChannels {
    raw_tx: broadcast::Sender<Arc<RawAudioChunk>>,
    analyzed_tx: broadcast::Sender<Arc<AnalyzedAudioFrame>>,
}

struct ClearChannelsGuard {
    channels: Arc<Mutex<Option<TapChannels>>>,
}

impl Drop for ClearChannelsGuard {
    fn drop(&mut self) {
        let mut guard = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = None;
    }
}

struct ActiveTap {
    info: Arc<Mutex<AudioCaptureInfo>>,
    channels: Arc<Mutex<Option<TapChannels>>>,
    hub_stop: Arc<AtomicBool>,
    current_gen_stop: Arc<Mutex<Arc<AtomicBool>>>,
    _supervisor_join: Mutex<Option<JoinHandle<()>>>,
}

impl ActiveTap {
    fn is_alive(&self) -> bool {
        !self.hub_stop.load(Ordering::Relaxed)
            && self
                .channels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
    }

    fn current_info(&self) -> AudioCaptureInfo {
        self.info
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn subscribe_raw(&self) -> Result<broadcast::Receiver<Arc<RawAudioChunk>>, S2Error> {
        let guard = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .map(|ch| ch.raw_tx.subscribe())
            .ok_or_else(|| S2Error::Adapter("audio capture tap has closed".into()))
    }

    fn subscribe_analyzed(&self) -> Result<broadcast::Receiver<Arc<AnalyzedAudioFrame>>, S2Error> {
        let guard = self
            .channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .map(|ch| ch.analyzed_tx.subscribe())
            .ok_or_else(|| S2Error::Adapter("audio capture tap has closed".into()))
    }
}

impl Drop for ActiveTap {
    fn drop(&mut self) {
        self.hub_stop.store(true, Ordering::SeqCst);
        let gen_stop = self
            .current_gen_stop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gen_stop.store(true, Ordering::SeqCst);
    }
}

/// Active subscriber handle to a shared [`AudioTapHub`] capture stream (raw PCM chunks).
///
/// Dropping the last subscriber for a [`TapKey`] automatically signals the underlying
/// OS audio capture thread to terminate (0% idle CPU).
pub struct AudioTapSubscription {
    _tap: Arc<ActiveTap>,
    pub info: AudioCaptureInfo,
    pub rx: broadcast::Receiver<Arc<RawAudioChunk>>,
}

impl AudioTapSubscription {
    /// Returns the number of currently active subscribers sharing this underlying capture tap.
    pub fn shared_subscriber_count(&self) -> usize {
        Arc::strong_count(&self._tap)
    }
}

/// Active subscriber handle receiving pre-computed [`AnalyzedAudioFrame`]s from a shared
/// upstream FFT analyzer (O(1) FFT work regardless of subscriber count).
pub struct AnalyzedTapSubscription {
    _tap: Arc<ActiveTap>,
    pub info: AudioCaptureInfo,
    pub rx: broadcast::Receiver<Arc<AnalyzedAudioFrame>>,
}

impl AnalyzedTapSubscription {
    /// Returns the number of currently active subscribers sharing this underlying capture tap.
    pub fn shared_subscriber_count(&self) -> usize {
        Arc::strong_count(&self._tap)
    }
}

/// Thread-safe, demand-activated audio capture hub multiplexing one OS audio tap and one
/// upstream FFT analyzer per [`TapKey`] across all concurrent subscribers, with automatic
/// self-healing re-attach on endpoint invalidation or disconnect.
#[derive(Default)]
pub struct AudioTapHub {
    taps: Mutex<HashMap<TapKey, Weak<ActiveTap>>>,
}

impl AudioTapHub {
    pub fn new() -> Self {
        Self {
            taps: Mutex::new(HashMap::new()),
        }
    }

    fn get_or_start_tap(
        &self,
        adapter: &Arc<dyn MediaAdapter>,
        device_key: Option<&str>,
        direction: AudioDirection,
    ) -> Result<Arc<ActiveTap>, S2Error> {
        let norm_key = device_key
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let tap_key: TapKey = (norm_key, direction);

        let mut guard = self
            .taps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, weak| weak.strong_count() > 0);

        if let Some(existing) = guard.get(&tap_key).and_then(Weak::upgrade)
            && existing.is_alive()
        {
            return Ok(existing);
        }

        let (gen_tx, mut gen_rx) = broadcast::channel::<Arc<RawAudioChunk>>(16);
        let gen_stop = Arc::new(AtomicBool::new(false));
        let (initial_info, initial_handle) =
            adapter.start_audio_capture(device_key, direction, gen_tx, Arc::clone(&gen_stop))?;

        let (raw_tx, _) = broadcast::channel::<Arc<RawAudioChunk>>(16);
        let (analyzed_tx, _) = broadcast::channel::<Arc<AnalyzedAudioFrame>>(16);
        let channels = Arc::new(Mutex::new(Some(TapChannels {
            raw_tx: raw_tx.clone(),
            analyzed_tx: analyzed_tx.clone(),
        })));
        let shared_info = Arc::new(Mutex::new(initial_info.clone()));
        let hub_stop = Arc::new(AtomicBool::new(false));
        let current_gen_stop = Arc::new(Mutex::new(gen_stop));

        let adapter_ref = Arc::clone(adapter);
        let device_key_owned = device_key.map(ToOwned::to_owned);
        let channels_ref = Arc::clone(&channels);
        let info_ref = Arc::clone(&shared_info);
        let hub_stop_ref = Arc::clone(&hub_stop);
        let current_gen_stop_ref = Arc::clone(&current_gen_stop);

        let supervisor_join = std::thread::Builder::new()
            .name("s2-fft-analyzer".to_owned())
            .spawn(move || {
                let _clear_guard = ClearChannelsGuard {
                    channels: channels_ref,
                };
                let mut analyzer = SharedTapAnalyzer::new();
                let mut current_info = initial_info;
                let mut capture_join: Option<JoinHandle<()>> = Some(initial_handle);
                let mut reattach_attempts = 0usize;

                while !hub_stop_ref.load(Ordering::Relaxed) {
                    match gen_rx.blocking_recv() {
                        Ok(chunk) => {
                            reattach_attempts = 0;
                            if chunk.device_id != current_info.device_id
                                || chunk.sample_rate_hz != current_info.sample_rate_hz
                                || chunk.native_channels != current_info.native_channels
                            {
                                analyzer = SharedTapAnalyzer::new();
                                current_info = AudioCaptureInfo {
                                    device_id: chunk.device_id.clone(),
                                    sample_rate_hz: chunk.sample_rate_hz,
                                    native_channels: chunk.native_channels,
                                };
                                let mut info_guard = info_ref
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                *info_guard = current_info.clone();
                            }

                            if raw_tx.receiver_count() > 0 {
                                let _ = raw_tx.send(Arc::clone(&chunk));
                            }
                            if analyzed_tx.receiver_count() > 0 {
                                let analyzed = Arc::new(analyzer.analyze(&chunk));
                                let _ = analyzed_tx.send(analyzed);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => {
                            if let Some(handle) = capture_join.take() {
                                let _ = handle.join();
                            }
                            if hub_stop_ref.load(Ordering::Relaxed) {
                                break;
                            }

                            // Self-healing re-attach loop (e.g. Bluetooth disconnect, default
                            // endpoint switch, WASAPI AUDCLNT_E_DEVICE_INVALIDATED, or pipe EOF).
                            let mut reattached = false;
                            while !hub_stop_ref.load(Ordering::Relaxed)
                                && reattach_attempts < AUDIO_REATTACH_MAX_ATTEMPTS
                            {
                                if !sleep_interruptible(
                                    AUDIO_REATTACH_BACKOFF,
                                    AUDIO_REATTACH_POLL_STEP,
                                    &hub_stop_ref,
                                ) {
                                    break;
                                }
                                reattach_attempts += 1;

                                let (next_tx, next_rx) =
                                    broadcast::channel::<Arc<RawAudioChunk>>(16);
                                let next_gen_stop = Arc::new(AtomicBool::new(false));
                                {
                                    let mut gen_guard = current_gen_stop_ref
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    *gen_guard = Arc::clone(&next_gen_stop);
                                }
                                if hub_stop_ref.load(Ordering::Relaxed) {
                                    next_gen_stop.store(true, Ordering::SeqCst);
                                    break;
                                }

                                match adapter_ref.start_audio_capture(
                                    device_key_owned.as_deref(),
                                    direction,
                                    next_tx,
                                    Arc::clone(&next_gen_stop),
                                ) {
                                    Ok((new_info, new_handle)) => {
                                        if hub_stop_ref.load(Ordering::Relaxed) {
                                            next_gen_stop.store(true, Ordering::SeqCst);
                                            let _ = new_handle.join();
                                            break;
                                        }
                                        if new_info != current_info {
                                            analyzer = SharedTapAnalyzer::new();
                                            current_info = new_info.clone();
                                            let mut info_guard = info_ref
                                                .lock()
                                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                                            *info_guard = new_info;
                                        }
                                        gen_rx = next_rx;
                                        capture_join = Some(new_handle);
                                        reattach_attempts = 0;
                                        reattached = true;
                                        break;
                                    }
                                    Err(err) => {
                                        if !is_recoverable_audio_error(&err) {
                                            break;
                                        }
                                    }
                                }
                            }

                            if !reattached {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn shared FFT thread: {e}")))?;

        let tap = Arc::new(ActiveTap {
            info: shared_info,
            channels,
            hub_stop,
            current_gen_stop,
            _supervisor_join: Mutex::new(Some(supervisor_join)),
        });
        guard.insert(tap_key, Arc::downgrade(&tap));
        Ok(tap)
    }

    /// Subscribes to raw PCM chunks for `(device_key, direction)`.
    pub fn subscribe(
        &self,
        adapter: &Arc<dyn MediaAdapter>,
        device_key: Option<&str>,
        direction: AudioDirection,
    ) -> Result<AudioTapSubscription, S2Error> {
        let tap = self.get_or_start_tap(adapter, device_key, direction)?;
        let rx = tap.subscribe_raw()?;
        let info = tap.current_info();
        Ok(AudioTapSubscription {
            _tap: tap,
            info,
            rx,
        })
    }

    /// Subscribes to shared upstream FFT frames for `(device_key, direction)` (O(1) FFT cost
    /// shared across all concurrent subscribers regardless of `bins`/`layout`).
    pub fn subscribe_analyzed(
        &self,
        adapter: &Arc<dyn MediaAdapter>,
        device_key: Option<&str>,
        direction: AudioDirection,
    ) -> Result<AnalyzedTapSubscription, S2Error> {
        let tap = self.get_or_start_tap(adapter, device_key, direction)?;
        let rx = tap.subscribe_analyzed()?;
        let info = tap.current_info();
        Ok(AnalyzedTapSubscription {
            _tap: tap,
            info,
            rx,
        })
    }

    /// Returns the number of currently active underlying OS capture taps.
    pub fn active_tap_count(&self) -> usize {
        let mut guard = self
            .taps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, weak| weak.strong_count() > 0);
        guard.len()
    }
}
