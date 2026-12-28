use super::*;

// ============================================================================
// Pure-Rust Portable RIFF/WAVE (`.wav`) Media Reader
// ============================================================================

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
pub(super) const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WavSampleFormat {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

impl WavSampleFormat {
    const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Pcm32 | Self::Float32 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct WavHeaderInfo {
    sample_rate_hz: u32,
    channels: u16,
    block_align: usize,
    sample_format: WavSampleFormat,
    data_offset: u64,
    data_size: u64,
}

/// Returns `true` if `normalized_path` has a `.wav`/`.wave` extension or begins with `RIFF....WAVE`.
pub(crate) fn is_wav_file_candidate(normalized_path: &str) -> bool {
    let low = normalized_path.to_ascii_lowercase();
    if low.ends_with(".wav") || low.ends_with(".wave") {
        return true;
    }
    if let Ok(mut file) = fs::File::open(normalized_path) {
        let mut hdr = [0u8; 12];
        if file.read_exact(&mut hdr).is_ok() && &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"WAVE" {
            return true;
        }
    }
    false
}

fn parse_wav_header<R: Read + Seek>(
    label: &str,
    reader: &mut R,
    file_len: u64,
) -> Result<WavHeaderInfo, S2Error> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| S2Error::Adapter(format!("failed to seek WAV file `{label}`: {e}")))?;

    let mut riff = [0u8; 12];
    reader
        .read_exact(&mut riff)
        .map_err(|e| S2Error::Adapter(format!("invalid WAV header in `{label}`: {e}")))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(S2Error::Adapter(format!(
            "unsupported audio container `{label}`: missing RIFF/WAVE header"
        )));
    }

    let mut fmt_info: Option<(u32, u16, usize, WavSampleFormat)> = None;
    let mut data_info: Option<(u64, u64)> = None;

    loop {
        let mut chunk_hdr = [0u8; 8];
        match reader.read_exact(&mut chunk_hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => {
                return Err(S2Error::Adapter(format!(
                    "failed reading WAV chunk header in `{label}`: {e}"
                )));
            }
        }
        let chunk_id = &chunk_hdr[0..4];
        let chunk_size =
            u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);
        let payload_pos = reader.stream_position().map_err(|e| {
            S2Error::Adapter(format!("failed to get WAV position in `{label}`: {e}"))
        })?;

        if chunk_id == b"fmt " {
            if chunk_size < 16 {
                return Err(S2Error::Adapter(format!(
                    "invalid WAV `fmt ` chunk size ({chunk_size}) in `{label}`"
                )));
            }
            let to_read = (chunk_size as usize).min(64);
            let mut fmt_buf = vec![0u8; to_read];
            reader.read_exact(&mut fmt_buf).map_err(|e| {
                S2Error::Adapter(format!("truncated WAV `fmt ` chunk in `{label}`: {e}"))
            })?;

            let format_tag = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            let channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
            let sample_rate_hz =
                u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            let raw_block_align = u16::from_le_bytes([fmt_buf[12], fmt_buf[13]]);
            let bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);

            if channels == 0 || channels > 8 {
                return Err(S2Error::Adapter(format!(
                    "unsupported WAV channel count `{channels}` in `{label}` (expected 1..=8)"
                )));
            }
            if sample_rate_hz == 0 {
                return Err(S2Error::Adapter(format!(
                    "invalid WAV sample rate `0` in `{label}`"
                )));
            }

            let effective_tag = if format_tag == 0xFFFE {
                if fmt_buf.len() < 40 {
                    return Err(S2Error::Adapter(format!(
                        "truncated WAVE_FORMAT_EXTENSIBLE `fmt ` chunk in `{label}`"
                    )));
                }
                let subformat = &fmt_buf[24..40];
                if subformat == KSDATAFORMAT_SUBTYPE_PCM {
                    1u16
                } else if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    3u16
                } else {
                    return Err(S2Error::Adapter(format!(
                        "unsupported WAVE_FORMAT_EXTENSIBLE subformat in `{label}` (expected PCM or IEEE float)"
                    )));
                }
            } else {
                format_tag
            };

            let sample_format = match (effective_tag, bits_per_sample) {
                (1, 16) => WavSampleFormat::Pcm16,
                (1, 24) => WavSampleFormat::Pcm24,
                (1, 32) => WavSampleFormat::Pcm32,
                (3, 32) => WavSampleFormat::Float32,
                (tag, bits) => {
                    return Err(S2Error::Adapter(format!(
                        "unsupported WAV audio format tag `0x{tag:04X}` with {bits}-bit samples in `{label}` (supported: PCM 16/24/32-bit and IEEE float 32-bit)"
                    )));
                }
            };

            let min_align = usize::from(channels) * sample_format.bytes_per_sample();
            let block_align = usize::from(raw_block_align).max(min_align);
            fmt_info = Some((sample_rate_hz, channels, block_align, sample_format));

            let pad = u64::from(chunk_size & 1);
            let next_pos = payload_pos
                .saturating_add(u64::from(chunk_size))
                .saturating_add(pad);
            if next_pos <= file_len {
                reader.seek(SeekFrom::Start(next_pos)).map_err(|e| {
                    S2Error::Adapter(format!("failed seeking WAV in `{label}`: {e}"))
                })?;
            } else {
                break;
            }
        } else if chunk_id == b"data" {
            let avail = file_len.saturating_sub(payload_pos);
            let data_size = if chunk_size == u32::MAX || u64::from(chunk_size) > avail {
                avail
            } else {
                u64::from(chunk_size)
            };
            data_info = Some((payload_pos, data_size));
            if fmt_info.is_some() {
                break;
            }
            let pad = u64::from(chunk_size & 1);
            let next_pos = payload_pos.saturating_add(data_size).saturating_add(pad);
            if next_pos <= file_len {
                reader.seek(SeekFrom::Start(next_pos)).map_err(|e| {
                    S2Error::Adapter(format!("failed seeking WAV in `{label}`: {e}"))
                })?;
            } else {
                break;
            }
        } else {
            let pad = u64::from(chunk_size & 1);
            let next_pos = payload_pos
                .saturating_add(u64::from(chunk_size))
                .saturating_add(pad);
            if next_pos > file_len {
                break;
            }
            reader.seek(SeekFrom::Start(next_pos)).map_err(|e| {
                S2Error::Adapter(format!("failed skipping WAV chunk in `{label}`: {e}"))
            })?;
        }
    }

    let (sample_rate_hz, channels, block_align, sample_format) = fmt_info.ok_or_else(|| {
        S2Error::Adapter(format!("invalid WAV file `{label}`: missing `fmt ` chunk"))
    })?;
    let (data_offset, data_size) = data_info.ok_or_else(|| {
        S2Error::Adapter(format!("invalid WAV file `{label}`: missing `data` chunk"))
    })?;

    Ok(WavHeaderInfo {
        sample_rate_hz,
        channels,
        block_align,
        sample_format,
        data_offset,
        data_size,
    })
}

/// Probes a RIFF/WAVE `.wav` audio file in pure Rust without external codecs.
pub fn probe_wav_file(path: &str) -> Result<MediaFileProbe, S2Error> {
    let normalized = normalize_file_path(path);
    let file = fs::File::open(&normalized)
        .map_err(|e| S2Error::Adapter(format!("failed to open WAV file `{normalized}`: {e}")))?;
    let file_len = file
        .metadata()
        .map_err(|e| S2Error::Adapter(format!("failed to stat WAV file `{normalized}`: {e}")))?
        .len();
    let mut reader = BufReader::new(file);
    let hdr = parse_wav_header(&normalized, &mut reader, file_len)?;

    Ok(MediaFileProbe {
        has_video: false,
        has_audio: true,
        width: None,
        height: None,
        fps: None,
        sample_rate_hz: Some(hdr.sample_rate_hz),
        channels: Some(hdr.channels),
        backend: "rust/wav-reader".to_owned(),
    })
}

struct WavMediaReader {
    label: String,
    probe: MediaFileProbe,
    reader: BufReader<fs::File>,
    header: WavHeaderInfo,
    remaining_bytes: u64,
    want_audio: bool,
    loop_media: bool,
    frames_per_chunk: usize,
    chunk_duration: Duration,
    next_emit: Option<Instant>,
    raw_buf: Vec<u8>,
}

impl MediaFileReaderSession for WavMediaReader {
    fn probe(&self) -> &MediaFileProbe {
        &self.probe
    }

    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error> {
        if !self.want_audio {
            return Ok(MediaFilePacket::EndOfStream);
        }
        let bpf = self.header.block_align as u64;
        if bpf == 0 {
            return Ok(MediaFilePacket::EndOfStream);
        }

        if self.remaining_bytes < bpf {
            if self.loop_media && self.header.data_size >= bpf {
                self.reader
                    .seek(SeekFrom::Start(self.header.data_offset))
                    .map_err(|e| {
                        S2Error::Adapter(format!("failed to rewind WAV `{}`: {e}", self.label))
                    })?;
                self.remaining_bytes = self.header.data_size;
            } else {
                return Ok(MediaFilePacket::EndOfStream);
            }
        }

        // Smooth 1x real-time pacing when looping live broadcasts; unthrottled for finite transcodes.
        if self.loop_media {
            let now = Instant::now();
            if let Some(target) = self.next_emit {
                if target > now {
                    std::thread::sleep(target.duration_since(now));
                }
                let after = Instant::now();
                if after.duration_since(target) > Duration::from_millis(120) {
                    self.next_emit = Some(after + self.chunk_duration);
                } else {
                    self.next_emit = Some(target + self.chunk_duration);
                }
            } else {
                self.next_emit = Some(now + self.chunk_duration);
            }
        }

        let max_bytes = (self.frames_per_chunk * self.header.block_align) as u64;
        let to_read_raw = self.remaining_bytes.min(max_bytes);
        let frames_to_read = (to_read_raw / bpf) as usize;
        if frames_to_read == 0 {
            return Ok(MediaFilePacket::EndOfStream);
        }
        let bytes_to_read = frames_to_read * self.header.block_align;
        self.raw_buf.resize(bytes_to_read, 0);

        let mut filled = 0usize;
        while filled < bytes_to_read {
            match self.reader.read(&mut self.raw_buf[filled..bytes_to_read]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(S2Error::Adapter(format!(
                        "failed reading WAV audio data from `{}`: {e}",
                        self.label
                    )));
                }
            }
        }

        let complete_frames = filled / self.header.block_align;
        let consumed = complete_frames * self.header.block_align;
        self.remaining_bytes = self.remaining_bytes.saturating_sub(consumed as u64);

        if complete_frames == 0 {
            if self.loop_media && self.header.data_size >= bpf {
                self.reader
                    .seek(SeekFrom::Start(self.header.data_offset))
                    .map_err(|e| {
                        S2Error::Adapter(format!("failed to rewind WAV `{}`: {e}", self.label))
                    })?;
                self.remaining_bytes = self.header.data_size;
                return self.next_packet();
            }
            return Ok(MediaFilePacket::EndOfStream);
        }

        let channels = usize::from(self.header.channels);
        let bps = self.header.sample_format.bytes_per_sample();
        let mut samples = Vec::with_capacity(complete_frames * channels);

        for frame_idx in 0..complete_frames {
            let frame_base = frame_idx * self.header.block_align;
            for ch in 0..channels {
                let off = frame_base + ch * bps;
                let sample = match self.header.sample_format {
                    WavSampleFormat::Pcm16 => {
                        let v = i16::from_le_bytes([self.raw_buf[off], self.raw_buf[off + 1]]);
                        (f32::from(v) / 32768.0).clamp(-1.0, 1.0)
                    }
                    WavSampleFormat::Pcm24 => {
                        let b0 = i32::from(self.raw_buf[off]);
                        let b1 = i32::from(self.raw_buf[off + 1]) << 8;
                        let b2 = i32::from(self.raw_buf[off + 2]) << 16;
                        let signed = ((b0 | b1 | b2) << 8) >> 8;
                        ((signed as f32) / 8_388_608.0).clamp(-1.0, 1.0)
                    }
                    WavSampleFormat::Pcm32 => {
                        let v = i32::from_le_bytes([
                            self.raw_buf[off],
                            self.raw_buf[off + 1],
                            self.raw_buf[off + 2],
                            self.raw_buf[off + 3],
                        ]);
                        ((v as f64 / 2_147_483_648.0) as f32).clamp(-1.0, 1.0)
                    }
                    WavSampleFormat::Float32 => {
                        let v = f32::from_le_bytes([
                            self.raw_buf[off],
                            self.raw_buf[off + 1],
                            self.raw_buf[off + 2],
                            self.raw_buf[off + 3],
                        ]);
                        if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) }
                    }
                };
                samples.push(sample);
            }
        }

        Ok(MediaFilePacket::AudioChunk(RawAudioChunk {
            device_id: self.label.clone(),
            sample_rate_hz: self.header.sample_rate_hz,
            native_channels: self.header.channels.clamp(1, 8) as u8,
            samples,
        }))
    }
}

/// Opens a pure-Rust streaming `.wav` media reader emitting ~20 ms [`RawAudioChunk`] packets.
pub fn open_wav_media_reader(
    opts: MediaFileOpenOptions,
) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
    let normalized = normalize_file_path(&opts.path);
    let file = fs::File::open(&normalized)
        .map_err(|e| S2Error::Adapter(format!("failed to open WAV file `{normalized}`: {e}")))?;
    let file_len = file
        .metadata()
        .map_err(|e| S2Error::Adapter(format!("failed to stat WAV file `{normalized}`: {e}")))?
        .len();
    let mut reader = BufReader::new(file);
    let header = parse_wav_header(&normalized, &mut reader, file_len)?;
    reader
        .seek(SeekFrom::Start(header.data_offset))
        .map_err(|e| S2Error::Adapter(format!("failed to seek WAV data in `{normalized}`: {e}")))?;

    let frames_per_chunk = ((header.sample_rate_hz as usize) / 50).max(1);
    let chunk_duration = Duration::from_micros(
        ((frames_per_chunk as u64) * 1_000_000) / u64::from(header.sample_rate_hz.max(1)),
    );

    let probe = MediaFileProbe {
        has_video: false,
        has_audio: true,
        width: None,
        height: None,
        fps: None,
        sample_rate_hz: Some(header.sample_rate_hz),
        channels: Some(header.channels),
        backend: "rust/wav-reader".to_owned(),
    };

    Ok(Box::new(WavMediaReader {
        label: normalized,
        probe,
        reader,
        header,
        remaining_bytes: header.data_size,
        want_audio: opts.want_audio,
        loop_media: opts.loop_media,
        frames_per_chunk,
        chunk_duration,
        next_emit: None,
        raw_buf: Vec::with_capacity(frames_per_chunk * header.block_align),
    }))
}
