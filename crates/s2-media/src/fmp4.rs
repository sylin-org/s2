#![forbid(unsafe_code)]

//! Standalone, zero-dependency ISO BMFF fragmented MP4 (`fMP4`) muxer,
//! Annex-B/AVCC H.264 NAL utilities, BT.709 RGB24-to-NV12 color converter,
//! AAC-LC `AudioSpecificConfig` builder, and streaming RIFF/WAV encoder.

const IDENTITY_MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

const TFHD_FLAG_DEFAULT_BASE_IS_MOOF: u32 = 0x020000;
const TRUN_FLAGS: u32 = 0x000701; // data-offset | sample-duration | sample-size | sample-flags
const SAMPLE_FLAG_SYNC: u32 = 0x0200_0000;
const SAMPLE_FLAG_NON_SYNC: u32 = 0x0101_0000;

// ============================================================================
// 1. Streaming RIFF/WAV Encoder
// ============================================================================

/// Builds a standard 44-byte RIFF/WAVE PCM16LE streaming header using
/// `0xFFFF_FFFF` placeholder sizes so browsers, VLC, and ffmpeg can play
/// unbounded live audio streams.
pub fn wav_streaming_header(sample_rate: u32, channels: u16) -> Vec<u8> {
    let block_align = channels.saturating_mul(2);
    let byte_rate = sample_rate.saturating_mul(u32::from(block_align));

    let mut hdr = Vec::with_capacity(44);
    hdr.extend_from_slice(b"RIFF");
    hdr.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // streaming RIFF size
    hdr.extend_from_slice(b"WAVE");

    // fmt subchunk
    hdr.extend_from_slice(b"fmt ");
    hdr.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    hdr.extend_from_slice(&1u16.to_le_bytes()); // audio format = 1 (PCM)
    hdr.extend_from_slice(&channels.to_le_bytes());
    hdr.extend_from_slice(&sample_rate.to_le_bytes());
    hdr.extend_from_slice(&byte_rate.to_le_bytes());
    hdr.extend_from_slice(&block_align.to_le_bytes());
    hdr.extend_from_slice(&16u16.to_le_bytes()); // bits per sample = 16

    // data subchunk
    hdr.extend_from_slice(b"data");
    hdr.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // streaming data size
    hdr
}

/// Converts normalized `f32` PCM samples with `gain` applied into clamped
/// little-endian signed 16-bit PCM bytes (`2` bytes per sample).
pub fn f32_pcm_to_i16le_bytes(samples: &[f32], gain: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(2));
    for &s in samples {
        let scaled = s * gain;
        let clamped = if scaled.is_nan() {
            0.0
        } else {
            scaled.clamp(-1.0, 1.0)
        };
        let pcm = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

/// Patches the RIFF chunk size (`4..8`) and `data` chunk size (`40..44`) in a
/// finished 44-byte-header WAV buffer for finite clip recording.
pub fn patch_wav_header_sizes(wav: &mut [u8]) {
    if wav.len() < 44 {
        return;
    }
    let riff_size = u32::try_from(wav.len() - 8).unwrap_or(u32::MAX);
    let data_size = u32::try_from(wav.len() - 44).unwrap_or(u32::MAX);
    wav[4..8].copy_from_slice(&riff_size.to_le_bytes());
    wav[40..44].copy_from_slice(&data_size.to_le_bytes());
}

// ============================================================================
// 2. BT.709 Limited-Range RGB24 -> NV12 Conversion
// ============================================================================

/// Aligns `(width, height)` upward to the nearest even dimensions required by
/// 4:2:0 planar/semi-planar YUV formats (`NV12`).
pub fn align_even_dims(width: u32, height: u32) -> (u32, u32) {
    let w_even = width.saturating_add(width & 1);
    let h_even = height.saturating_add(height & 1);
    (w_even, h_even)
}

/// Converts packed 24-bit RGB (`R, G, B`) to tightly packed BT.709 limited-range
/// NV12 (`Y` plane `16..=235` followed by interleaved `UV` plane `16..=240`).
///
/// Odd dimensions are cleanly padded to even `(w_even, h_even)` via edge-pixel
/// replication using [`align_even_dims`].
pub fn rgb24_to_nv12(rgb: &[u8], width: u32, height: u32) -> Vec<u8> {
    if width == 0 || height == 0 {
        return Vec::new();
    }

    let (w_even, h_even) = align_even_dims(width, height);
    let w_e = w_even as usize;
    let h_e = h_even as usize;
    let src_w = width as usize;
    let src_h = height as usize;

    let y_plane_len = w_e * h_e;
    let uv_plane_len = y_plane_len / 2;
    let mut out = vec![0u8; y_plane_len + uv_plane_len];
    let (y_plane, uv_plane) = out.split_at_mut(y_plane_len);

    // Helper closure to fetch an RGB pixel with edge clamping for odd padding.
    let fetch_rgb = |x: usize, y: usize| -> (i32, i32, i32) {
        let sx = x.min(src_w - 1);
        let sy = y.min(src_h - 1);
        let idx = (sy * src_w + sx) * 3;
        if idx + 2 < rgb.len() {
            (
                i32::from(rgb[idx]),
                i32::from(rgb[idx + 1]),
                i32::from(rgb[idx + 2]),
            )
        } else {
            (0, 0, 0)
        }
    };

    // BT.709 limited-range fixed-point (Q16) luma & chroma coefficients:
    //   Y  = 16  + (( 11966*R + 40254*G +  4064*B + 32768) >> 16)   in [16, 235]
    //   Cb = 128 + ((-6596*R  - 22189*G + 28785*B + 32768) >> 16)   in [16, 240]
    //   Cr = 128 + (( 28785*R - 26145*G -  2640*B + 32768) >> 16)   in [16, 240]
    #[inline]
    fn rgb_to_y(r: i32, g: i32, b: i32) -> u8 {
        let y = 16 + ((11_966 * r + 40_254 * g + 4_064 * b + 32_768) >> 16);
        y.clamp(16, 235) as u8
    }

    let mut uv_idx = 0usize;
    for by in (0..h_e).step_by(2) {
        let row0 = by * w_e;
        let row1 = (by + 1) * w_e;
        for bx in (0..w_e).step_by(2) {
            let (r00, g00, b00) = fetch_rgb(bx, by);
            let (r01, g01, b01) = fetch_rgb(bx + 1, by);
            let (r10, g10, b10) = fetch_rgb(bx, by + 1);
            let (r11, g11, b11) = fetch_rgb(bx + 1, by + 1);

            y_plane[row0 + bx] = rgb_to_y(r00, g00, b00);
            y_plane[row0 + bx + 1] = rgb_to_y(r01, g01, b01);
            y_plane[row1 + bx] = rgb_to_y(r10, g10, b10);
            y_plane[row1 + bx + 1] = rgb_to_y(r11, g11, b11);

            let r_sum = r00 + r01 + r10 + r11;
            let g_sum = g00 + g01 + g10 + g11;
            let b_sum = b00 + b01 + b10 + b11;

            let u = 128 + ((-6_596 * r_sum - 22_189 * g_sum + 28_785 * b_sum + 131_072) >> 18);
            let v = 128 + ((28_785 * r_sum - 26_145 * g_sum - 2_640 * b_sum + 131_072) >> 18);

            uv_plane[uv_idx] = u.clamp(16, 240) as u8;
            uv_plane[uv_idx + 1] = v.clamp(16, 240) as u8;
            uv_idx += 2;
        }
    }

    out
}

// ============================================================================
// 3. H.264 Annex-B / AVCC NAL Utilities
// ============================================================================

/// A single H.264 NAL unit sliced from an Annex-B bitstream (start code stripped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct H264Nal<'a> {
    pub nal_type: u8,
    pub payload: &'a [u8],
}

/// Splits an Annex-B H.264 bitstream into NAL units, handling both 3-byte
/// (`00 00 01`) and 4-byte (`00 00 00 01`) start codes.
pub fn split_annex_b_nals(bitstream: &[u8]) -> Vec<H264Nal<'_>> {
    let mut nals = Vec::new();
    let len = bitstream.len();
    let mut i = 0usize;
    let mut nal_start: Option<usize> = None;

    while i < len {
        let sc_len = if i + 3 < len
            && bitstream[i] == 0
            && bitstream[i + 1] == 0
            && bitstream[i + 2] == 0
            && bitstream[i + 3] == 1
        {
            4
        } else if i + 2 < len && bitstream[i] == 0 && bitstream[i + 1] == 0 && bitstream[i + 2] == 1
        {
            3
        } else {
            0
        };

        if sc_len > 0 {
            if let Some(start) = nal_start
                && start < i
            {
                let payload = &bitstream[start..i];
                nals.push(H264Nal {
                    nal_type: payload[0] & 0x1F,
                    payload,
                });
            }
            i += sc_len;
            nal_start = Some(i);
        } else {
            i += 1;
        }
    }

    if let Some(start) = nal_start
        && start < len
    {
        let payload = &bitstream[start..len];
        nals.push(H264Nal {
            nal_type: payload[0] & 0x1F,
            payload,
        });
    }

    nals
}

/// Extracts the first SPS (NAL type `7`) and PPS (NAL type `8`) without start
/// codes from an Annex-B H.264 bitstream.
pub fn extract_sps_pps(bitstream: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let mut sps = None;
    let mut pps = None;
    for nal in split_annex_b_nals(bitstream) {
        match nal.nal_type {
            7 if sps.is_none() => sps = Some(nal.payload.to_vec()),
            8 if pps.is_none() => pps = Some(nal.payload.to_vec()),
            _ => {}
        }
        if sps.is_some() && pps.is_some() {
            break;
        }
    }
    (sps, pps)
}

/// Converts an Annex-B H.264 access unit into 4-byte big-endian length-prefixed
/// AVCC sample bytes suitable for `avc1` MP4 samples.
///
/// Omits out-of-band parameter sets (`SPS` = 7, `PPS` = 8), access unit
/// delimiters (`AUD` = 9), and CBR padding filler data (`Filler` = 12, commonly
/// emitted by hardware encoders like AMD AMF). Returns `(avcc_bytes, is_keyframe)`
/// where `is_keyframe` is `true` if any NAL unit has `nal_type == 5` (IDR slice).
pub fn annex_b_to_avcc(bitstream: &[u8]) -> (Vec<u8>, bool) {
    let nals = split_annex_b_nals(bitstream);
    let mut avcc = Vec::with_capacity(bitstream.len());
    let mut is_keyframe = false;

    for nal in nals {
        if matches!(nal.nal_type, 7..=9 | 12) {
            continue;
        }
        if nal.nal_type == 5 {
            is_keyframe = true;
        }
        let Ok(nal_len) = u32::try_from(nal.payload.len()) else {
            continue;
        };
        avcc.extend_from_slice(&nal_len.to_be_bytes());
        avcc.extend_from_slice(nal.payload);
    }

    (avcc, is_keyframe)
}

// ============================================================================
// 4. AAC-LC AudioSpecificConfig Builder
// ============================================================================

/// Builds a 2-byte ISO/IEC 14496-3 `AudioSpecificConfig` for AAC-LC
/// (`audioObjectType = 2`).
pub fn aac_lc_audio_specific_config(sample_rate: u32, channels: u16) -> [u8; 2] {
    const OBJECT_TYPE_AAC_LC: u8 = 2;
    let freq_idx: u8 = match sample_rate {
        96_000 => 0,
        88_200 => 1,
        64_000 => 2,
        48_000 => 3,
        44_100 => 4,
        32_000 => 5,
        24_000 => 6,
        22_050 => 7,
        16_000 => 8,
        12_000 => 9,
        11_025 => 10,
        8_000 => 11,
        7_350 => 12,
        _ => 3, // default to 48 kHz index
    };
    let chan_cfg: u8 = match channels {
        8 => 7,
        c => (c.min(7)) as u8,
    };

    let b0 = (OBJECT_TYPE_AAC_LC << 3) | ((freq_idx >> 1) & 0x07);
    let b1 = ((freq_idx & 0x01) << 7) | ((chan_cfg & 0x0F) << 3);
    [b0, b1]
}

// ============================================================================
// 5. Fragmented MP4 (ISO BMFF fMP4) Muxer
// ============================================================================

/// Configuration for an H.264 (`avc1`) video track in [`Fmp4Muxer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H264TrackConfig {
    pub width: u32,
    pub height: u32,
    pub timescale: u32,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

/// Configuration for an AAC-LC (`mp4a`) audio track in [`Fmp4Muxer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AacTrackConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub audio_specific_config: Vec<u8>,
}

/// A single encoded media sample (AVCC H.264 access unit or raw AAC frame)
/// to be muxed into a fragmented MP4 `moof` + `mdat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fmp4Sample {
    pub data: Vec<u8>,
    pub duration: u32,
    pub is_sync: bool,
}

/// Standards-compliant ISO BMFF fragmented MP4 (`fMP4`) muxer supporting
/// video-only (H.264), audio-only (AAC-LC), and muxed A+V streams.
#[derive(Debug, Clone)]
pub struct Fmp4Muxer {
    video: Option<H264TrackConfig>,
    audio: Option<AacTrackConfig>,
    video_track_id: Option<u32>,
    audio_track_id: Option<u32>,
    next_track_id: u32,
    sequence_number: u32,
    video_decode_time: u64,
    audio_decode_time: u64,
}

impl Fmp4Muxer {
    /// Creates a new `Fmp4Muxer` for video-only, audio-only, or muxed A+V output.
    pub fn new(
        video: Option<H264TrackConfig>,
        audio: Option<AacTrackConfig>,
    ) -> Result<Self, String> {
        if video.is_none() && audio.is_none() {
            return Err("Fmp4Muxer requires at least one video or audio track".into());
        }

        if let Some(ref v) = video {
            if v.width == 0 || v.height == 0 {
                return Err("video width and height must be non-zero".into());
            }
            if v.width > u32::from(u16::MAX) || v.height > u32::from(u16::MAX) {
                return Err("video dimensions exceed ISO BMFF u16 limits".into());
            }
            if v.timescale == 0 {
                return Err("video timescale must be non-zero".into());
            }
            if v.sps.len() < 4 {
                return Err(
                    "H.264 SPS must be at least 4 bytes (header + profile/compat/level)".into(),
                );
            }
            if v.sps.len() > usize::from(u16::MAX) {
                return Err("H.264 SPS exceeds u16 length".into());
            }
            if v.pps.is_empty() || v.pps.len() > usize::from(u16::MAX) {
                return Err("H.264 PPS must be 1..=65535 bytes".into());
            }
        }

        if let Some(ref a) = audio {
            if a.sample_rate == 0 {
                return Err("audio sample_rate must be non-zero".into());
            }
            if a.channels == 0 {
                return Err("audio channels must be non-zero".into());
            }
            if a.audio_specific_config.is_empty() || a.audio_specific_config.len() > 4096 {
                return Err("audio_specific_config must be 1..=4096 bytes".into());
            }
        }

        let mut next_id = 1u32;
        let video_track_id = video.as_ref().map(|_| {
            let id = next_id;
            next_id += 1;
            id
        });
        let audio_track_id = audio.as_ref().map(|_| {
            let id = next_id;
            next_id += 1;
            id
        });

        Ok(Self {
            video,
            audio,
            video_track_id,
            audio_track_id,
            next_track_id: next_id,
            sequence_number: 1,
            video_decode_time: 0,
            audio_decode_time: 0,
        })
    }

    /// Returns the next fragment `sequence_number` that will be emitted.
    pub fn sequence_number(&self) -> u32 {
        self.sequence_number
    }

    /// Returns the accumulated video `baseMediaDecodeTime` in video timescale ticks.
    pub fn video_decode_time(&self) -> u64 {
        self.video_decode_time
    }

    /// Returns the accumulated audio `baseMediaDecodeTime` in audio sample-rate ticks.
    pub fn audio_decode_time(&self) -> u64 {
        self.audio_decode_time
    }

    /// Returns the assigned video track ID (`Some(1)` if configured).
    pub fn video_track_id(&self) -> Option<u32> {
        self.video_track_id
    }

    /// Returns the assigned audio track ID (`Some(2)` if video is also configured, else `Some(1)`).
    pub fn audio_track_id(&self) -> Option<u32> {
        self.audio_track_id
    }

    /// Emits the fMP4 initialization segment (`ftyp` + `moov`).
    pub fn init_segment(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1024);

        // ftyp box
        write_box(&mut out, b"ftyp", |buf| {
            buf.extend_from_slice(b"isom");
            buf.extend_from_slice(&512u32.to_be_bytes());
            for brand in [b"isom", b"iso5", b"iso6", b"mp41", b"avc1"] {
                buf.extend_from_slice(brand);
            }
        });

        // moov box
        write_box(&mut out, b"moov", |moov| {
            // mvhd (version 0, flags 0)
            write_full_box(moov, b"mvhd", 0, 0, |mvhd| {
                mvhd.extend_from_slice(&0u32.to_be_bytes()); // creation_time
                mvhd.extend_from_slice(&0u32.to_be_bytes()); // modification_time
                mvhd.extend_from_slice(&1000u32.to_be_bytes()); // timescale
                mvhd.extend_from_slice(&0u32.to_be_bytes()); // duration
                mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate = 1.0
                mvhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume = 1.0
                mvhd.extend_from_slice(&[0u8; 10]); // reserved
                for m in IDENTITY_MATRIX {
                    mvhd.extend_from_slice(&m.to_be_bytes());
                }
                mvhd.extend_from_slice(&[0u8; 24]); // pre_defined
                mvhd.extend_from_slice(&self.next_track_id.to_be_bytes());
            });

            if let (Some(video), Some(track_id)) = (&self.video, self.video_track_id) {
                write_video_trak(moov, track_id, video);
            }

            if let (Some(audio), Some(track_id)) = (&self.audio, self.audio_track_id) {
                write_audio_trak(moov, track_id, audio);
            }

            // mvex box with one trex per configured track
            write_box(moov, b"mvex", |mvex| {
                if let Some(track_id) = self.video_track_id {
                    write_trex(mvex, track_id, 0);
                }
                if let Some(track_id) = self.audio_track_id {
                    write_trex(mvex, track_id, 0);
                }
            });
        });

        out
    }

    /// Emits a single video-track `moof` + `mdat` fragment.
    pub fn video_fragment(&mut self, samples: &[Fmp4Sample]) -> Result<Vec<u8>, String> {
        let track_id = self
            .video_track_id
            .ok_or_else(|| "video track is not configured".to_string())?;
        if samples.is_empty() {
            return Err("video_fragment requires at least one sample".into());
        }

        let payload_len = total_payload_len(samples)?;
        let mut frag = Vec::with_capacity(128 + samples.len() * 12 + payload_len);

        let mut data_offset_pos = 0usize;
        write_box(&mut frag, b"moof", |moof| {
            write_mfhd(moof, self.sequence_number);
            data_offset_pos = write_traf(moof, track_id, self.video_decode_time, samples, false);
        });

        let moof_len = frag.len();
        let data_offset = i32::try_from(moof_len.checked_add(8).ok_or("moof length overflow")?)
            .map_err(|_| "video data_offset exceeds i32::MAX".to_string())?;
        frag[data_offset_pos..data_offset_pos + 4].copy_from_slice(&data_offset.to_be_bytes());

        write_mdat(&mut frag, &[samples], payload_len)?;

        self.sequence_number = self.sequence_number.wrapping_add(1);
        for s in samples {
            self.video_decode_time = self.video_decode_time.saturating_add(u64::from(s.duration));
        }

        Ok(frag)
    }

    /// Emits a single audio-track `moof` + `mdat` fragment.
    pub fn audio_fragment(&mut self, samples: &[Fmp4Sample]) -> Result<Vec<u8>, String> {
        let track_id = self
            .audio_track_id
            .ok_or_else(|| "audio track is not configured".to_string())?;
        if samples.is_empty() {
            return Err("audio_fragment requires at least one sample".into());
        }

        let payload_len = total_payload_len(samples)?;
        let mut frag = Vec::with_capacity(128 + samples.len() * 12 + payload_len);

        let mut data_offset_pos = 0usize;
        write_box(&mut frag, b"moof", |moof| {
            write_mfhd(moof, self.sequence_number);
            data_offset_pos = write_traf(moof, track_id, self.audio_decode_time, samples, true);
        });

        let moof_len = frag.len();
        let data_offset = i32::try_from(moof_len.checked_add(8).ok_or("moof length overflow")?)
            .map_err(|_| "audio data_offset exceeds i32::MAX".to_string())?;
        frag[data_offset_pos..data_offset_pos + 4].copy_from_slice(&data_offset.to_be_bytes());

        write_mdat(&mut frag, &[samples], payload_len)?;

        self.sequence_number = self.sequence_number.wrapping_add(1);
        for s in samples {
            self.audio_decode_time = self.audio_decode_time.saturating_add(u64::from(s.duration));
        }

        Ok(frag)
    }

    /// Emits a single `moof` containing both video and audio `traf` boxes (when
    /// non-empty) followed by one combined `mdat` box with exact per-track
    /// `data_offset` values patched.
    pub fn mux_av_fragment(
        &mut self,
        video_samples: &[Fmp4Sample],
        audio_samples: &[Fmp4Sample],
    ) -> Result<Vec<u8>, String> {
        if video_samples.is_empty() && audio_samples.is_empty() {
            return Err("mux_av_fragment requires at least one video or audio sample".into());
        }

        let video_track_id = if !video_samples.is_empty() {
            Some(
                self.video_track_id
                    .ok_or_else(|| "video track is not configured".to_string())?,
            )
        } else {
            None
        };

        let audio_track_id = if !audio_samples.is_empty() {
            Some(
                self.audio_track_id
                    .ok_or_else(|| "audio track is not configured".to_string())?,
            )
        } else {
            None
        };

        let video_payload_len = total_payload_len(video_samples)?;
        let audio_payload_len = total_payload_len(audio_samples)?;
        let total_payload = video_payload_len
            .checked_add(audio_payload_len)
            .ok_or_else(|| "mdat payload length overflow".to_string())?;
        let _ = u32::try_from(
            total_payload
                .checked_add(8)
                .ok_or_else(|| "mdat box size overflow".to_string())?,
        )
        .map_err(|_| "mdat box exceeds u32::MAX bytes".to_string())?;

        let mut frag = Vec::with_capacity(
            200 + (video_samples.len() + audio_samples.len()) * 12 + total_payload,
        );

        let mut video_offset_pos: Option<usize> = None;
        let mut audio_offset_pos: Option<usize> = None;

        write_box(&mut frag, b"moof", |moof| {
            write_mfhd(moof, self.sequence_number);
            if let Some(tid) = video_track_id {
                video_offset_pos = Some(write_traf(
                    moof,
                    tid,
                    self.video_decode_time,
                    video_samples,
                    false,
                ));
            }
            if let Some(tid) = audio_track_id {
                audio_offset_pos = Some(write_traf(
                    moof,
                    tid,
                    self.audio_decode_time,
                    audio_samples,
                    true,
                ));
            }
        });

        let moof_len = frag.len();
        let mdat_payload_start = moof_len
            .checked_add(8)
            .ok_or_else(|| "moof length overflow".to_string())?;

        if let Some(pos) = video_offset_pos {
            let offset = i32::try_from(mdat_payload_start)
                .map_err(|_| "video data_offset exceeds i32::MAX".to_string())?;
            frag[pos..pos + 4].copy_from_slice(&offset.to_be_bytes());
        }

        if let Some(pos) = audio_offset_pos {
            let audio_start = mdat_payload_start
                .checked_add(video_payload_len)
                .ok_or_else(|| "audio data_offset overflow".to_string())?;
            let offset = i32::try_from(audio_start)
                .map_err(|_| "audio data_offset exceeds i32::MAX".to_string())?;
            frag[pos..pos + 4].copy_from_slice(&offset.to_be_bytes());
        }

        write_mdat(&mut frag, &[video_samples, audio_samples], total_payload)?;

        self.sequence_number = self.sequence_number.wrapping_add(1);
        for s in video_samples {
            self.video_decode_time = self.video_decode_time.saturating_add(u64::from(s.duration));
        }
        for s in audio_samples {
            self.audio_decode_time = self.audio_decode_time.saturating_add(u64::from(s.duration));
        }

        Ok(frag)
    }
}

// ============================================================================
// Internal ISO BMFF Box Builders
// ============================================================================

fn write_box(out: &mut Vec<u8>, fourcc: &[u8; 4], write_body: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(fourcc);
    write_body(out);
    let size = u32::try_from(out.len() - start).expect("ISO BMFF box exceeds u32::MAX bytes");
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

fn write_full_box(
    out: &mut Vec<u8>,
    fourcc: &[u8; 4],
    version: u8,
    flags: u32,
    write_body: impl FnOnce(&mut Vec<u8>),
) {
    write_box(out, fourcc, |buf| {
        let vf = (u32::from(version) << 24) | (flags & 0x00FF_FFFF);
        buf.extend_from_slice(&vf.to_be_bytes());
        write_body(buf);
    });
}

fn write_video_trak(out: &mut Vec<u8>, track_id: u32, cfg: &H264TrackConfig) {
    write_box(out, b"trak", |trak| {
        // tkhd: version 0, flags = 3 (track_enabled | track_in_movie)
        write_full_box(trak, b"tkhd", 0, 0x000003, |tkhd| {
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // creation_time
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // modification_time
            tkhd.extend_from_slice(&track_id.to_be_bytes());
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // reserved
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // duration
            tkhd.extend_from_slice(&[0u8; 8]); // reserved
            tkhd.extend_from_slice(&0i16.to_be_bytes()); // layer
            tkhd.extend_from_slice(&0i16.to_be_bytes()); // alternate_group
            tkhd.extend_from_slice(&0u16.to_be_bytes()); // volume (0 for video)
            tkhd.extend_from_slice(&0u16.to_be_bytes()); // reserved
            for m in IDENTITY_MATRIX {
                tkhd.extend_from_slice(&m.to_be_bytes());
            }
            tkhd.extend_from_slice(&(cfg.width << 16).to_be_bytes());
            tkhd.extend_from_slice(&(cfg.height << 16).to_be_bytes());
        });

        write_box(trak, b"mdia", |mdia| {
            write_mdhd(mdia, cfg.timescale);
            write_hdlr(mdia, b"vide", b"VideoHandler\0");

            write_box(mdia, b"minf", |minf| {
                // vmhd: version 0, flags = 1 (ISO/IEC 14496-12 §12.1.2)
                write_full_box(minf, b"vmhd", 0, 1, |vmhd| {
                    vmhd.extend_from_slice(&0u16.to_be_bytes()); // graphicsmode
                    vmhd.extend_from_slice(&[0u8; 6]); // opcolor[3]
                });
                write_dinf(minf);

                write_box(minf, b"stbl", |stbl| {
                    write_full_box(stbl, b"stsd", 0, 0, |stsd| {
                        stsd.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
                        write_box(stsd, b"avc1", |avc1| {
                            avc1.extend_from_slice(&[0u8; 6]); // reserved
                            avc1.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
                            avc1.extend_from_slice(&[0u8; 16]); // pre_defined + reserved + pre_defined[3]
                            avc1.extend_from_slice(&(cfg.width as u16).to_be_bytes());
                            avc1.extend_from_slice(&(cfg.height as u16).to_be_bytes());
                            avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horizresolution 72 dpi
                            avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vertresolution 72 dpi
                            avc1.extend_from_slice(&0u32.to_be_bytes()); // reserved
                            avc1.extend_from_slice(&1u16.to_be_bytes()); // frame_count
                            avc1.extend_from_slice(&[0u8; 32]); // compressorname
                            avc1.extend_from_slice(&0x0018u16.to_be_bytes()); // depth = 24
                            avc1.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined = -1

                            write_box(avc1, b"avcC", |avcc| {
                                avcc.push(1); // configurationVersion
                                avcc.push(cfg.sps[1]); // AVCProfileIndication
                                avcc.push(cfg.sps[2]); // profile_compatibility
                                avcc.push(cfg.sps[3]); // AVCLevelIndication
                                avcc.push(0xFF); // 6 reserved 1-bits | lengthSizeMinusOne (3 => 4 bytes)
                                avcc.push(0xE1); // 3 reserved 1-bits | numOfSequenceParameterSets (1)
                                avcc.extend_from_slice(&(cfg.sps.len() as u16).to_be_bytes());
                                avcc.extend_from_slice(&cfg.sps);
                                avcc.push(1); // numOfPictureParameterSets
                                avcc.extend_from_slice(&(cfg.pps.len() as u16).to_be_bytes());
                                avcc.extend_from_slice(&cfg.pps);
                            });
                        });
                    });
                    write_empty_sample_tables(stbl);
                });
            });
        });
    });
}

fn write_audio_trak(out: &mut Vec<u8>, track_id: u32, cfg: &AacTrackConfig) {
    write_box(out, b"trak", |trak| {
        // tkhd: version 0, flags = 3 (track_enabled | track_in_movie), volume = 0x0100
        write_full_box(trak, b"tkhd", 0, 0x000003, |tkhd| {
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // creation_time
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // modification_time
            tkhd.extend_from_slice(&track_id.to_be_bytes());
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // reserved
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // duration
            tkhd.extend_from_slice(&[0u8; 8]); // reserved
            tkhd.extend_from_slice(&0i16.to_be_bytes()); // layer
            tkhd.extend_from_slice(&0i16.to_be_bytes()); // alternate_group
            tkhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume = 1.0
            tkhd.extend_from_slice(&0u16.to_be_bytes()); // reserved
            for m in IDENTITY_MATRIX {
                tkhd.extend_from_slice(&m.to_be_bytes());
            }
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // width = 0
            tkhd.extend_from_slice(&0u32.to_be_bytes()); // height = 0
        });

        write_box(trak, b"mdia", |mdia| {
            write_mdhd(mdia, cfg.sample_rate);
            write_hdlr(mdia, b"soun", b"SoundHandler\0");

            write_box(mdia, b"minf", |minf| {
                // smhd: version 0, flags = 0
                write_full_box(minf, b"smhd", 0, 0, |smhd| {
                    smhd.extend_from_slice(&0i16.to_be_bytes()); // balance
                    smhd.extend_from_slice(&0u16.to_be_bytes()); // reserved
                });
                write_dinf(minf);

                write_box(minf, b"stbl", |stbl| {
                    write_full_box(stbl, b"stsd", 0, 0, |stsd| {
                        stsd.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
                        write_box(stsd, b"mp4a", |mp4a| {
                            mp4a.extend_from_slice(&[0u8; 6]); // reserved
                            mp4a.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
                            mp4a.extend_from_slice(&[0u8; 8]); // reserved[2]
                            mp4a.extend_from_slice(&cfg.channels.to_be_bytes());
                            mp4a.extend_from_slice(&16u16.to_be_bytes()); // samplesize = 16
                            mp4a.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
                            mp4a.extend_from_slice(&0u16.to_be_bytes()); // reserved
                            let sr_fixed = (cfg.sample_rate & 0xFFFF) << 16;
                            mp4a.extend_from_slice(&sr_fixed.to_be_bytes());

                            write_full_box(mp4a, b"esds", 0, 0, |esds| {
                                write_esds_payload(
                                    esds,
                                    track_id as u16,
                                    &cfg.audio_specific_config,
                                );
                            });
                        });
                    });
                    write_empty_sample_tables(stbl);
                });
            });
        });
    });
}

fn write_esds_payload(out: &mut Vec<u8>, es_id: u16, audio_specific_config: &[u8]) {
    // DecoderSpecificInfo (tag 0x05)
    let mut dsi = Vec::with_capacity(audio_specific_config.len() + 5);
    write_esds_descriptor(&mut dsi, 0x05, audio_specific_config);

    // DecoderConfigDescriptor (tag 0x04)
    let mut dcd_body = Vec::with_capacity(13 + dsi.len());
    dcd_body.push(0x40); // objectTypeIndication = MPEG-4 Audio (AAC)
    dcd_body.push(0x15); // streamType = AudioStream (0x05 << 2 | 0x01)
    dcd_body.extend_from_slice(&[0x00, 0x00, 0x00]); // bufferSizeDB (24-bit)
    dcd_body.extend_from_slice(&128_000u32.to_be_bytes()); // maxBitrate
    dcd_body.extend_from_slice(&128_000u32.to_be_bytes()); // avgBitrate
    dcd_body.extend_from_slice(&dsi);

    let mut dcd = Vec::with_capacity(dcd_body.len() + 5);
    write_esds_descriptor(&mut dcd, 0x04, &dcd_body);

    // SLConfigDescriptor (tag 0x06)
    let mut sl = Vec::with_capacity(3);
    write_esds_descriptor(&mut sl, 0x06, &[0x02]);

    // ES_Descriptor (tag 0x03)
    let mut es_body = Vec::with_capacity(3 + dcd.len() + sl.len());
    es_body.extend_from_slice(&es_id.to_be_bytes());
    es_body.push(0x00); // flags
    es_body.extend_from_slice(&dcd);
    es_body.extend_from_slice(&sl);

    write_esds_descriptor(out, 0x03, &es_body);
}

fn write_esds_descriptor(out: &mut Vec<u8>, tag: u8, payload: &[u8]) {
    out.push(tag);
    let len = payload.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len < 0x4000 {
        out.push((((len >> 7) as u8) & 0x7F) | 0x80);
        out.push((len as u8) & 0x7F);
    } else if len < 0x20_0000 {
        out.push((((len >> 14) as u8) & 0x7F) | 0x80);
        out.push((((len >> 7) as u8) & 0x7F) | 0x80);
        out.push((len as u8) & 0x7F);
    } else {
        out.push((((len >> 21) as u8) & 0x7F) | 0x80);
        out.push((((len >> 14) as u8) & 0x7F) | 0x80);
        out.push((((len >> 7) as u8) & 0x7F) | 0x80);
        out.push((len as u8) & 0x7F);
    }
    out.extend_from_slice(payload);
}

fn write_mdhd(out: &mut Vec<u8>, timescale: u32) {
    write_full_box(out, b"mdhd", 0, 0, |mdhd| {
        mdhd.extend_from_slice(&0u32.to_be_bytes()); // creation_time
        mdhd.extend_from_slice(&0u32.to_be_bytes()); // modification_time
        mdhd.extend_from_slice(&timescale.to_be_bytes());
        mdhd.extend_from_slice(&0u32.to_be_bytes()); // duration
        mdhd.extend_from_slice(&0x55C4u16.to_be_bytes()); // language = "und"
        mdhd.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    });
}

fn write_hdlr(out: &mut Vec<u8>, handler_type: &[u8; 4], name: &[u8]) {
    write_full_box(out, b"hdlr", 0, 0, |hdlr| {
        hdlr.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
        hdlr.extend_from_slice(handler_type);
        hdlr.extend_from_slice(&[0u8; 12]); // reserved[3]
        hdlr.extend_from_slice(name);
    });
}

fn write_dinf(out: &mut Vec<u8>) {
    write_box(out, b"dinf", |dinf| {
        write_full_box(dinf, b"dref", 0, 0, |dref| {
            dref.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
            write_full_box(dref, b"url ", 0, 1, |_| {}); // self-contained flag = 1
        });
    });
}

fn write_empty_sample_tables(stbl: &mut Vec<u8>) {
    write_full_box(stbl, b"stts", 0, 0, |b| {
        b.extend_from_slice(&0u32.to_be_bytes())
    });
    write_full_box(stbl, b"stsc", 0, 0, |b| {
        b.extend_from_slice(&0u32.to_be_bytes())
    });
    write_full_box(stbl, b"stsz", 0, 0, |b| {
        b.extend_from_slice(&0u32.to_be_bytes()); // sample_size
        b.extend_from_slice(&0u32.to_be_bytes()); // sample_count
    });
    write_full_box(stbl, b"stco", 0, 0, |b| {
        b.extend_from_slice(&0u32.to_be_bytes())
    });
}

fn write_trex(out: &mut Vec<u8>, track_id: u32, default_sample_flags: u32) {
    write_full_box(out, b"trex", 0, 0, |trex| {
        trex.extend_from_slice(&track_id.to_be_bytes());
        trex.extend_from_slice(&1u32.to_be_bytes()); // default_sample_description_index
        trex.extend_from_slice(&0u32.to_be_bytes()); // default_sample_duration
        trex.extend_from_slice(&0u32.to_be_bytes()); // default_sample_size
        trex.extend_from_slice(&default_sample_flags.to_be_bytes());
    });
}

fn write_mfhd(out: &mut Vec<u8>, sequence_number: u32) {
    write_full_box(out, b"mfhd", 0, 0, |mfhd| {
        mfhd.extend_from_slice(&sequence_number.to_be_bytes());
    });
}

fn write_traf(
    out: &mut Vec<u8>,
    track_id: u32,
    base_media_decode_time: u64,
    samples: &[Fmp4Sample],
    force_sync: bool,
) -> usize {
    let mut data_offset_pos = 0usize;
    write_box(out, b"traf", |traf| {
        write_full_box(traf, b"tfhd", 0, TFHD_FLAG_DEFAULT_BASE_IS_MOOF, |tfhd| {
            tfhd.extend_from_slice(&track_id.to_be_bytes());
        });

        write_full_box(traf, b"tfdt", 1, 0, |tfdt| {
            tfdt.extend_from_slice(&base_media_decode_time.to_be_bytes());
        });

        write_full_box(traf, b"trun", 0, TRUN_FLAGS, |trun| {
            trun.extend_from_slice(&(samples.len() as u32).to_be_bytes());
            data_offset_pos = trun.len();
            trun.extend_from_slice(&0i32.to_be_bytes()); // patched after moof finishes
            for sample in samples {
                let flags = if force_sync || sample.is_sync {
                    SAMPLE_FLAG_SYNC
                } else {
                    SAMPLE_FLAG_NON_SYNC
                };
                trun.extend_from_slice(&sample.duration.to_be_bytes());
                trun.extend_from_slice(&(sample.data.len() as u32).to_be_bytes());
                trun.extend_from_slice(&flags.to_be_bytes());
            }
        });
    });
    data_offset_pos
}

fn total_payload_len(samples: &[Fmp4Sample]) -> Result<usize, String> {
    let mut total = 0usize;
    for s in samples {
        let _ = u32::try_from(s.data.len())
            .map_err(|_| "sample payload exceeds u32::MAX bytes".to_string())?;
        total = total
            .checked_add(s.data.len())
            .ok_or_else(|| "fragment payload length overflow".to_string())?;
    }
    let _ = u32::try_from(total.checked_add(8).ok_or("mdat box size overflow")?)
        .map_err(|_| "mdat box exceeds u32::MAX bytes".to_string())?;
    Ok(total)
}

fn write_mdat(
    out: &mut Vec<u8>,
    groups: &[&[Fmp4Sample]],
    total_payload: usize,
) -> Result<(), String> {
    let mdat_size = u32::try_from(
        total_payload
            .checked_add(8)
            .ok_or_else(|| "mdat box size overflow".to_string())?,
    )
    .map_err(|_| "mdat box exceeds u32::MAX bytes".to_string())?;
    out.extend_from_slice(&mdat_size.to_be_bytes());
    out.extend_from_slice(b"mdat");
    for group in groups {
        for sample in *group {
            out.extend_from_slice(&sample.data);
        }
    }
    Ok(())
}

// ============================================================================
// Unit Tests & ISO BMFF Box Walker
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy)]
    struct BoxView<'a> {
        fourcc: [u8; 4],
        size: usize,
        body: &'a [u8],
    }

    fn walk_boxes(buf: &[u8]) -> Vec<BoxView<'_>> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < buf.len() {
            assert!(
                pos + 8 <= buf.len(),
                "truncated box header at offset {pos} of {}",
                buf.len()
            );
            let size = u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            let fourcc: [u8; 4] = buf[pos + 4..pos + 8].try_into().unwrap();
            assert!(
                size >= 8,
                "invalid box size {size} for {:?} at offset {pos}",
                String::from_utf8_lossy(&fourcc)
            );
            assert!(
                pos + size <= buf.len(),
                "box {:?} at {pos} with size {size} exceeds buffer len {}",
                String::from_utf8_lossy(&fourcc),
                buf.len()
            );
            out.push(BoxView {
                fourcc,
                size,
                body: &buf[pos + 8..pos + size],
            });
            pos += size;
        }
        assert_eq!(pos, buf.len(), "box sizes must sum exactly to buffer len");
        out
    }

    fn find_box<'a>(boxes: &[BoxView<'a>], fourcc: &[u8; 4]) -> BoxView<'a> {
        *boxes
            .iter()
            .find(|b| &b.fourcc == fourcc)
            .unwrap_or_else(|| panic!("missing box {:?}", String::from_utf8_lossy(fourcc)))
    }

    fn sample_video_config() -> H264TrackConfig {
        // Minimal valid Baseline profile level 3.1 SPS & PPS
        H264TrackConfig {
            width: 1920,
            height: 1080,
            timescale: 90_000,
            sps: vec![0x67, 0x42, 0xC0, 0x1F, 0xDA, 0x01, 0xE0, 0x08],
            pps: vec![0x68, 0xCE, 0x3C, 0x80],
        }
    }

    fn sample_audio_config() -> AacTrackConfig {
        AacTrackConfig {
            sample_rate: 48_000,
            channels: 2,
            audio_specific_config: aac_lc_audio_specific_config(48_000, 2).to_vec(),
        }
    }

    // --- WAV tests ---

    #[test]
    fn wav_header_and_patch_sizes() {
        let mut wav = wav_streaming_header(48_000, 2);
        assert_eq!(wav.len(), 44);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()),
            0xFFFF_FFFF
        );
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1); // PCM
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 2); // stereo
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 48_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 192_000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 4);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()),
            0xFFFF_FFFF
        );

        // Append 100 bytes of PCM data and patch sizes for finite clip.
        wav.extend_from_slice(&[0x55; 100]);
        patch_wav_header_sizes(&mut wav);
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 136);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 100);
    }

    #[test]
    fn wav_f32_pcm_clamping_and_gain() {
        let samples = [0.0f32, 0.5, -0.5, 2.0, -3.5, f32::NAN];
        let bytes = f32_pcm_to_i16le_bytes(&samples, 1.0);
        assert_eq!(bytes.len(), 12);
        let decoded: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(decoded[0], 0);
        assert_eq!(decoded[1], 16384);
        assert_eq!(decoded[2], -16384);
        assert_eq!(decoded[3], 32767);
        assert_eq!(decoded[4], -32767);
        assert_eq!(decoded[5], 0);

        let boosted = f32_pcm_to_i16le_bytes(&[0.5, -0.5], 2.0);
        let b0 = i16::from_le_bytes([boosted[0], boosted[1]]);
        let b1 = i16::from_le_bytes([boosted[2], boosted[3]]);
        assert_eq!(b0, 32767);
        assert_eq!(b1, -32767);
    }

    // --- RGB24 -> NV12 tests ---

    #[test]
    fn rgb24_to_nv12_primary_colors_bt709() {
        // Pure black 2x2
        let black = vec![0u8; 2 * 2 * 3];
        let nv12_black = rgb24_to_nv12(&black, 2, 2);
        assert_eq!(nv12_black, vec![16, 16, 16, 16, 128, 128]);

        // Pure white 2x2
        let white = vec![255u8; 2 * 2 * 3];
        let nv12_white = rgb24_to_nv12(&white, 2, 2);
        assert_eq!(nv12_white, vec![235, 235, 235, 235, 128, 128]);

        // Pure red 2x2: BT.709 limited range => Y=63, U=102, V=240
        let red = [255u8, 0, 0].repeat(4);
        let nv12_red = rgb24_to_nv12(&red, 2, 2);
        assert_eq!(nv12_red, vec![63, 63, 63, 63, 102, 240]);
    }

    #[test]
    fn rgb24_to_nv12_odd_dimension_alignment() {
        assert_eq!(align_even_dims(0, 0), (0, 0));
        assert_eq!(align_even_dims(1, 3), (2, 4));
        assert_eq!(align_even_dims(1920, 1080), (1920, 1080));
        assert_eq!(align_even_dims(1365, 767), (1366, 768));

        // 3x3 pure white -> padded to 4x4 (Y=16 bytes, UV=8 bytes)
        let white_3x3 = vec![255u8; 3 * 3 * 3];
        let nv12 = rgb24_to_nv12(&white_3x3, 3, 3);
        assert_eq!(nv12.len(), 4 * 4 + (4 * 4) / 2);
        assert!(nv12[..16].iter().all(|&y| y == 235));
        assert!(nv12[16..].iter().all(|&c| c == 128));
    }

    // --- H.264 Annex-B / AVCC tests ---

    #[test]
    fn annex_b_split_extract_and_avcc_conversion() {
        let mut bs = Vec::new();
        // 4-byte start code + AUD (type 9)
        bs.extend_from_slice(&[0, 0, 0, 1, 0x09, 0xF0]);
        // 4-byte start code + SPS (type 7)
        bs.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1F]);
        // 3-byte start code + PPS (type 8)
        bs.extend_from_slice(&[0, 0, 1, 0x68, 0xCE, 0x3C, 0x80]);
        // 4-byte start code + IDR slice (type 5)
        bs.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00, 0x00, 0x03, 0x01]);

        let nals = split_annex_b_nals(&bs);
        assert_eq!(nals.len(), 4);
        assert_eq!(nals[0].nal_type, 9);
        assert_eq!(nals[1].nal_type, 7);
        assert_eq!(nals[1].payload, &[0x67, 0x42, 0xC0, 0x1F]);
        assert_eq!(nals[2].nal_type, 8);
        assert_eq!(nals[2].payload, &[0x68, 0xCE, 0x3C, 0x80]);
        assert_eq!(nals[3].nal_type, 5);
        assert_eq!(nals[3].payload, &[0x65, 0x88, 0x84, 0x00, 0x00, 0x03, 0x01]);

        let (sps, pps) = extract_sps_pps(&bs);
        assert_eq!(sps.as_deref(), Some(&[0x67, 0x42, 0xC0, 0x1F][..]));
        assert_eq!(pps.as_deref(), Some(&[0x68, 0xCE, 0x3C, 0x80][..]));

        let (avcc, is_keyframe) = annex_b_to_avcc(&bs);
        assert!(is_keyframe);
        // Only the 7-byte IDR NAL should remain, prefixed with 4-byte BE length.
        assert_eq!(avcc.len(), 4 + 7);
        assert_eq!(u32::from_be_bytes(avcc[0..4].try_into().unwrap()), 7);
        assert_eq!(&avcc[4..], nals[3].payload);

        // Non-IDR P-frame (type 1) with 3-byte start code
        let p_frame = [0, 0, 1, 0x41, 0x9A, 0x22, 0x11];
        let (p_avcc, p_is_key) = annex_b_to_avcc(&p_frame);
        assert!(!p_is_key);
        assert_eq!(u32::from_be_bytes(p_avcc[0..4].try_into().unwrap()), 4);
        assert_eq!(&p_avcc[4..], &[0x41, 0x9A, 0x22, 0x11]);
    }

    // --- AAC-LC AudioSpecificConfig golden vector ---

    #[test]
    fn aac_lc_audio_specific_config_golden_vectors() {
        // ISO 14496-3 classic golden vector: AAC-LC (2), 48000 Hz (idx 3), stereo (2)
        assert_eq!(aac_lc_audio_specific_config(48_000, 2), [0x11, 0x90]);
        // AAC-LC (2), 44100 Hz (idx 4), stereo (2)
        assert_eq!(aac_lc_audio_specific_config(44_100, 2), [0x12, 0x10]);
        // AAC-LC (2), 48000 Hz (idx 3), mono (1)
        assert_eq!(aac_lc_audio_specific_config(48_000, 1), [0x11, 0x88]);
    }

    // --- fMP4 Muxer tests (Video-only, Audio-only, and A+V muxed) ---

    fn verify_trak_stbl(trak_body: &[u8], expected_handler: &[u8; 4], expected_codec: &[u8; 4]) {
        let trak_children = walk_boxes(trak_body);
        let tkhd = find_box(&trak_children, b"tkhd");
        assert_eq!(tkhd.size, 92);
        let mdia = find_box(&trak_children, b"mdia");
        let mdia_children = walk_boxes(mdia.body);
        let mdhd = find_box(&mdia_children, b"mdhd");
        assert_eq!(mdhd.size, 32);
        let hdlr = find_box(&mdia_children, b"hdlr");
        assert_eq!(&hdlr.body[8..12], expected_handler);
        let minf = find_box(&mdia_children, b"minf");
        let minf_children = walk_boxes(minf.body);
        if expected_handler == b"vide" {
            let vmhd = find_box(&minf_children, b"vmhd");
            assert_eq!(vmhd.body[3], 1); // flags = 1
        } else {
            let _smhd = find_box(&minf_children, b"smhd");
        }
        let dinf = find_box(&minf_children, b"dinf");
        let dref = find_box(&walk_boxes(dinf.body), b"dref");
        assert_eq!(u32::from_be_bytes(dref.body[4..8].try_into().unwrap()), 1);
        let url_boxes = walk_boxes(&dref.body[8..]);
        let url = find_box(&url_boxes, b"url ");
        assert_eq!(url.body[3], 1); // self-contained

        let stbl = find_box(&minf_children, b"stbl");
        let stbl_children = walk_boxes(stbl.body);
        let stsd = find_box(&stbl_children, b"stsd");
        assert_eq!(u32::from_be_bytes(stsd.body[4..8].try_into().unwrap()), 1);
        let entries = walk_boxes(&stsd.body[8..]);
        let entry = find_box(&entries, expected_codec);

        if expected_codec == b"avc1" {
            // VisualSampleEntry fixed body is 78 bytes (86 - 8 header)
            let children = walk_boxes(&entry.body[78..]);
            let avcc = find_box(&children, b"avcC");
            assert_eq!(avcc.body[0], 1); // configurationVersion
            assert_eq!(avcc.body[4], 0xFF); // 4-byte NAL length prefix
            assert_eq!(avcc.body[5], 0xE1); // 1 SPS
        } else {
            // AudioSampleEntry fixed body is 28 bytes (36 - 8 header)
            let children = walk_boxes(&entry.body[28..]);
            let esds = find_box(&children, b"esds");
            // Version/flags = 0, followed by ES_Descriptor tag 0x03
            assert_eq!(&esds.body[0..4], &[0, 0, 0, 0]);
            assert_eq!(esds.body[4], 0x03);
            // Must contain 0x04 (DecoderConfigDescriptor), 0x40, 0x15, 0x05 (DSI), 0x11, 0x90, 0x06, 0x01, 0x02
            assert!(esds.body.windows(2).any(|w| w == [0x40, 0x15]));
            assert!(esds.body.windows(4).any(|w| w == [0x05, 0x02, 0x11, 0x90]));
            assert!(esds.body.windows(3).any(|w| w == [0x06, 0x01, 0x02]));
        }

        assert_eq!(find_box(&stbl_children, b"stts").size, 16);
        assert_eq!(find_box(&stbl_children, b"stsc").size, 16);
        assert_eq!(find_box(&stbl_children, b"stsz").size, 20);
        assert_eq!(find_box(&stbl_children, b"stco").size, 16);
    }

    #[test]
    fn fmp4_video_only_init_and_vfr_fragments() {
        let mut muxer = Fmp4Muxer::new(Some(sample_video_config()), None).unwrap();
        assert_eq!(muxer.video_track_id(), Some(1));
        assert_eq!(muxer.audio_track_id(), None);

        let init = muxer.init_segment();
        let top = walk_boxes(&init);
        assert_eq!(top.len(), 2);
        assert_eq!(&top[0].fourcc, b"ftyp");
        assert_eq!(&top[0].body[0..4], b"isom");
        assert_eq!(&top[1].fourcc, b"moov");

        let moov = walk_boxes(top[1].body);
        let mvhd = find_box(&moov, b"mvhd");
        assert_eq!(mvhd.size, 108);
        assert_eq!(
            u32::from_be_bytes(mvhd.body[96..100].try_into().unwrap()),
            2
        );

        let traks: Vec<&BoxView<'_>> = moov.iter().filter(|b| &b.fourcc == b"trak").collect();
        assert_eq!(traks.len(), 1);
        verify_trak_stbl(traks[0].body, b"vide", b"avc1");

        let mvex = find_box(&moov, b"mvex");
        let trexs = walk_boxes(mvex.body);
        assert_eq!(trexs.len(), 1);
        assert_eq!(&trexs[0].fourcc, b"trex");

        // Emit two variable-frame-rate (VFR) fragments and validate box offsets & timestamps.
        let s1 = Fmp4Sample {
            data: vec![0x00, 0x00, 0x00, 0x03, 0x65, 0xAA, 0xBB],
            duration: 3_000, // 33.33ms @ 90kHz
            is_sync: true,
        };
        let s2 = Fmp4Sample {
            data: vec![0x00, 0x00, 0x00, 0x02, 0x41, 0xCC],
            duration: 4_500, // 50ms @ 90kHz
            is_sync: false,
        };
        let frag1 = muxer.video_fragment(&[s1.clone(), s2.clone()]).unwrap();
        let frag2 = muxer
            .video_fragment(&[Fmp4Sample {
                data: vec![0x00, 0x00, 0x00, 0x02, 0x41, 0xDD],
                duration: 1_500,
                is_sync: false,
            }])
            .unwrap();

        assert_eq!(muxer.sequence_number(), 3);
        assert_eq!(muxer.video_decode_time(), 9_000);

        for (frag, expected_seq, expected_tfdt, expected_first_bytes) in [
            (&frag1, 1u32, 0u64, &s1.data[..]),
            (
                &frag2,
                2u32,
                7_500u64,
                &[0x00, 0x00, 0x00, 0x02, 0x41, 0xDD][..],
            ),
        ] {
            let boxes = walk_boxes(frag);
            assert_eq!(boxes.len(), 2);
            assert_eq!(&boxes[0].fourcc, b"moof");
            assert_eq!(&boxes[1].fourcc, b"mdat");

            let moof = walk_boxes(boxes[0].body);
            let mfhd = find_box(&moof, b"mfhd");
            assert_eq!(
                u32::from_be_bytes(mfhd.body[4..8].try_into().unwrap()),
                expected_seq
            );

            let traf = find_box(&moof, b"traf");
            let traf_children = walk_boxes(traf.body);
            let tfhd = find_box(&traf_children, b"tfhd");
            assert_eq!(
                u32::from_be_bytes(tfhd.body[0..4].try_into().unwrap()),
                0x0002_0000
            );
            assert_eq!(u32::from_be_bytes(tfhd.body[4..8].try_into().unwrap()), 1);

            let tfdt = find_box(&traf_children, b"tfdt");
            assert_eq!(tfdt.body[0], 1); // version 1
            assert_eq!(
                u64::from_be_bytes(tfdt.body[4..12].try_into().unwrap()),
                expected_tfdt
            );

            let trun = find_box(&traf_children, b"trun");
            assert_eq!(
                u32::from_be_bytes(trun.body[0..4].try_into().unwrap()),
                0x0000_0701
            );
            let data_offset = i32::from_be_bytes(trun.body[8..12].try_into().unwrap()) as usize;
            assert_eq!(data_offset, boxes[0].size + 8);
            assert_eq!(
                &frag[data_offset..data_offset + expected_first_bytes.len()],
                expected_first_bytes
            );
        }

        // Check sync vs non-sync flags inside frag1 trun
        let frag1_boxes = walk_boxes(&frag1);
        let moof1 = walk_boxes(frag1_boxes[0].body);
        let traf1 = walk_boxes(find_box(&moof1, b"traf").body);
        let trun1 = find_box(&traf1, b"trun");
        assert_eq!(
            u32::from_be_bytes(trun1.body[20..24].try_into().unwrap()),
            SAMPLE_FLAG_SYNC
        );
        assert_eq!(
            u32::from_be_bytes(trun1.body[32..36].try_into().unwrap()),
            SAMPLE_FLAG_NON_SYNC
        );
    }

    #[test]
    fn fmp4_audio_only_init_and_fragments() {
        let mut muxer = Fmp4Muxer::new(None, Some(sample_audio_config())).unwrap();
        assert_eq!(muxer.video_track_id(), None);
        assert_eq!(muxer.audio_track_id(), Some(1));

        let init = muxer.init_segment();
        let top = walk_boxes(&init);
        let moov = walk_boxes(top[1].body);
        let traks: Vec<&BoxView<'_>> = moov.iter().filter(|b| &b.fourcc == b"trak").collect();
        assert_eq!(traks.len(), 1);
        verify_trak_stbl(traks[0].body, b"soun", b"mp4a");

        let a1 = Fmp4Sample {
            data: vec![0xDE, 0x04, 0x00, 0x26, 0x20],
            duration: 1024,
            is_sync: true,
        };
        let a2 = Fmp4Sample {
            data: vec![0xDE, 0x04, 0x00, 0x26, 0x21],
            duration: 1024,
            is_sync: false, // audio forces sync flag 0x0200_0000
        };

        let frag = muxer.audio_fragment(&[a1.clone(), a2.clone()]).unwrap();
        let boxes = walk_boxes(&frag);
        assert_eq!(boxes.len(), 2);
        let moof = walk_boxes(boxes[0].body);
        let traf = walk_boxes(find_box(&moof, b"traf").body);
        let trun = find_box(&traf, b"trun");
        let data_offset = i32::from_be_bytes(trun.body[8..12].try_into().unwrap()) as usize;
        assert_eq!(data_offset, boxes[0].size + 8);
        assert_eq!(
            &frag[data_offset..data_offset + a1.data.len()],
            &a1.data[..]
        );
        assert_eq!(
            &frag[data_offset + a1.data.len()..data_offset + a1.data.len() + a2.data.len()],
            &a2.data[..]
        );
        assert_eq!(
            u32::from_be_bytes(trun.body[20..24].try_into().unwrap()),
            SAMPLE_FLAG_SYNC
        );
        assert_eq!(
            u32::from_be_bytes(trun.body[32..36].try_into().unwrap()),
            SAMPLE_FLAG_SYNC
        );
        assert_eq!(muxer.audio_decode_time(), 2048);
    }

    #[test]
    fn fmp4_av_muxed_init_and_dual_traf_fragment() {
        let mut muxer =
            Fmp4Muxer::new(Some(sample_video_config()), Some(sample_audio_config())).unwrap();
        assert_eq!(muxer.video_track_id(), Some(1));
        assert_eq!(muxer.audio_track_id(), Some(2));

        let init = muxer.init_segment();
        let top = walk_boxes(&init);
        let moov = walk_boxes(top[1].body);
        let mvhd = find_box(&moov, b"mvhd");
        assert_eq!(
            u32::from_be_bytes(mvhd.body[96..100].try_into().unwrap()),
            3
        );

        let traks: Vec<&BoxView<'_>> = moov.iter().filter(|b| &b.fourcc == b"trak").collect();
        assert_eq!(traks.len(), 2);
        verify_trak_stbl(traks[0].body, b"vide", b"avc1");
        verify_trak_stbl(traks[1].body, b"soun", b"mp4a");

        let mvex = find_box(&moov, b"mvex");
        let trexs = walk_boxes(mvex.body);
        assert_eq!(trexs.len(), 2);
        assert_eq!(
            u32::from_be_bytes(trexs[0].body[4..8].try_into().unwrap()),
            1
        );
        assert_eq!(
            u32::from_be_bytes(trexs[1].body[4..8].try_into().unwrap()),
            2
        );

        let v_samples = [Fmp4Sample {
            data: vec![0x00, 0x00, 0x00, 0x04, 0x65, 0x11, 0x22, 0x33],
            duration: 3_000,
            is_sync: true,
        }];
        let a_samples = [
            Fmp4Sample {
                data: vec![0xAA, 0xBB, 0xCC],
                duration: 1024,
                is_sync: true,
            },
            Fmp4Sample {
                data: vec![0xDD, 0xEE, 0xFF, 0x11],
                duration: 1024,
                is_sync: true,
            },
        ];

        let frag1 = muxer.mux_av_fragment(&v_samples, &a_samples).unwrap();
        let boxes = walk_boxes(&frag1);
        assert_eq!(boxes.len(), 2);
        assert_eq!(&boxes[0].fourcc, b"moof");
        assert_eq!(&boxes[1].fourcc, b"mdat");

        let moof = walk_boxes(boxes[0].body);
        let trafs: Vec<&BoxView<'_>> = moof.iter().filter(|b| &b.fourcc == b"traf").collect();
        assert_eq!(trafs.len(), 2);

        // Video traf -> points to start of mdat payload
        let v_traf = walk_boxes(trafs[0].body);
        let v_tfhd = find_box(&v_traf, b"tfhd");
        assert_eq!(u32::from_be_bytes(v_tfhd.body[4..8].try_into().unwrap()), 1);
        let v_trun = find_box(&v_traf, b"trun");
        let v_offset = i32::from_be_bytes(v_trun.body[8..12].try_into().unwrap()) as usize;
        assert_eq!(v_offset, boxes[0].size + 8);
        assert_eq!(
            &frag1[v_offset..v_offset + v_samples[0].data.len()],
            &v_samples[0].data[..]
        );

        // Audio traf -> points immediately after video payload inside mdat
        let a_traf = walk_boxes(trafs[1].body);
        let a_tfhd = find_box(&a_traf, b"tfhd");
        assert_eq!(u32::from_be_bytes(a_tfhd.body[4..8].try_into().unwrap()), 2);
        let a_trun = find_box(&a_traf, b"trun");
        let a_offset = i32::from_be_bytes(a_trun.body[8..12].try_into().unwrap()) as usize;
        assert_eq!(a_offset, boxes[0].size + 8 + v_samples[0].data.len());
        assert_eq!(
            &frag1[a_offset..a_offset + a_samples[0].data.len()],
            &a_samples[0].data[..]
        );
        assert_eq!(
            &frag1[a_offset + a_samples[0].data.len()
                ..a_offset + a_samples[0].data.len() + a_samples[1].data.len()],
            &a_samples[1].data[..]
        );

        // Second fragment checks monotonic sequence_number and independent tfdt clocks.
        let frag2 = muxer.mux_av_fragment(&v_samples, &a_samples).unwrap();
        let b2 = walk_boxes(&frag2);
        let m2 = walk_boxes(b2[0].body);
        assert_eq!(
            u32::from_be_bytes(find_box(&m2, b"mfhd").body[4..8].try_into().unwrap()),
            2
        );
        let trafs2: Vec<&BoxView<'_>> = m2.iter().filter(|b| &b.fourcc == b"traf").collect();
        let v_tfdt2 = find_box(&walk_boxes(trafs2[0].body), b"tfdt");
        let a_tfdt2 = find_box(&walk_boxes(trafs2[1].body), b"tfdt");
        assert_eq!(
            u64::from_be_bytes(v_tfdt2.body[4..12].try_into().unwrap()),
            3_000
        );
        assert_eq!(
            u64::from_be_bytes(a_tfdt2.body[4..12].try_into().unwrap()),
            2_048
        );
    }

    #[test]
    fn fmp4_validation_rejects_invalid_configs() {
        assert!(Fmp4Muxer::new(None, None).is_err());

        let mut bad_video = sample_video_config();
        bad_video.sps = vec![0x67, 0x42]; // too short
        assert!(Fmp4Muxer::new(Some(bad_video), None).is_err());

        let mut bad_audio = sample_audio_config();
        bad_audio.audio_specific_config.clear();
        assert!(Fmp4Muxer::new(None, Some(bad_audio)).is_err());

        let mut v_only = Fmp4Muxer::new(Some(sample_video_config()), None).unwrap();
        assert!(v_only.audio_fragment(&[]).is_err());
        assert!(v_only.video_fragment(&[]).is_err());
    }
}
