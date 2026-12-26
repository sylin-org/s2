use super::*;

pub(crate) const WAVE_FORMAT_PCM_TAG: u16 = 0x0001;
pub(crate) const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;
pub(crate) const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

/// `KSDATAFORMAT_SUBTYPE_PCM` `{00000001-0000-0010-8000-00aa00389b71}`
pub(crate) const KSDATAFORMAT_SUBTYPE_PCM_GUID: GUID =
    GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` `{00000003-0000-0010-8000-00aa00389b71}`
pub(crate) const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID: GUID =
    GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);

/// RAII guard for a `WAVEFORMATEX` buffer allocated by `IAudioClient::GetMixFormat`.
pub(super) struct OwnedWaveFormat(pub(super) *mut WAVEFORMATEX);

impl OwnedWaveFormat {
    pub(crate) fn as_ptr(&self) -> *const WAVEFORMATEX {
        self.0.cast_const()
    }
}

impl Drop for OwnedWaveFormat {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated via `CoTaskMemAlloc` by `IAudioClient::GetMixFormat`.
            unsafe {
                CoTaskMemFree(Some(self.0.cast()));
            }
        }
    }
}

/// Decodable shared-mode WASAPI sample encodings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WasapiSampleFormat {
    Float32,
    Pcm16,
    Pcm32,
}

impl WasapiSampleFormat {
    pub(crate) const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Float32 | Self::Pcm32 => 4,
            Self::Pcm16 => 2,
        }
    }
}

pub(crate) fn detect_sample_format(
    w_format_tag: u16,
    bits_per_sample: u16,
    sub_format: Option<GUID>,
) -> Result<WasapiSampleFormat, S2Error> {
    match w_format_tag {
        WAVE_FORMAT_IEEE_FLOAT_TAG if bits_per_sample == 32 => Ok(WasapiSampleFormat::Float32),
        WAVE_FORMAT_PCM_TAG if bits_per_sample == 16 => Ok(WasapiSampleFormat::Pcm16),
        WAVE_FORMAT_PCM_TAG if bits_per_sample == 32 => Ok(WasapiSampleFormat::Pcm32),
        WAVE_FORMAT_EXTENSIBLE_TAG => {
            let Some(guid) = sub_format else {
                return Err(S2Error::Adapter(
                    "WASAPI WAVEFORMATEXTENSIBLE missing SubFormat GUID (cbSize < 22)".into(),
                ));
            };
            if guid == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID && bits_per_sample == 32 {
                Ok(WasapiSampleFormat::Float32)
            } else if guid == KSDATAFORMAT_SUBTYPE_PCM_GUID && bits_per_sample == 16 {
                Ok(WasapiSampleFormat::Pcm16)
            } else if guid == KSDATAFORMAT_SUBTYPE_PCM_GUID && bits_per_sample == 32 {
                Ok(WasapiSampleFormat::Pcm32)
            } else {
                Err(S2Error::Adapter(format!(
                    "unsupported WASAPI extensible SubFormat {guid:?} ({bits_per_sample}-bit)"
                )))
            }
        }
        other => Err(S2Error::Adapter(format!(
            "unsupported WASAPI format tag 0x{other:04x} ({bits_per_sample}-bit)"
        ))),
    }
}

/// Parses a `WAVEFORMATEX` (and trailing `WAVEFORMATEXTENSIBLE` if present) using unaligned reads.
///
/// Returns `(channels, sample_rate_hz, block_align, sample_format)`.
pub(crate) fn parse_waveformat_ex(
    raw: *const WAVEFORMATEX,
) -> Result<(u8, u32, u16, WasapiSampleFormat), S2Error> {
    if raw.is_null() {
        return Err(S2Error::Adapter(
            "IAudioClient::GetMixFormat returned null WAVEFORMATEX".into(),
        ));
    }
    // SAFETY: `raw` is non-null and points to a valid `WAVEFORMATEX`; `read_unaligned` avoids
    // unaligned reference UB on `#[repr(C, packed(1))]`.
    let fmt = unsafe { raw.read_unaligned() };
    let w_format_tag = fmt.wFormatTag;
    let n_channels = fmt.nChannels;
    let sample_rate_hz = fmt.nSamplesPerSec;
    let block_align = fmt.nBlockAlign;
    let bits_per_sample = fmt.wBitsPerSample;
    let cb_size = fmt.cbSize;

    if n_channels == 0 {
        return Err(S2Error::Adapter(
            "WASAPI mix format reported 0 channels".into(),
        ));
    }
    if sample_rate_hz == 0 {
        return Err(S2Error::Adapter(
            "WASAPI mix format reported 0 Hz sample rate".into(),
        ));
    }

    let sub_format = if w_format_tag == WAVE_FORMAT_EXTENSIBLE_TAG && cb_size >= 22 {
        // SAFETY: `cbSize >= 22` guarantees the trailing `WAVEFORMATEXTENSIBLE` fields
        // (`Samples`, `dwChannelMask`, `SubFormat`) are present immediately after `Format`.
        let ext = unsafe { raw.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned() };
        Some(ext.SubFormat)
    } else {
        None
    };

    let sample_format = detect_sample_format(w_format_tag, bits_per_sample, sub_format)?;
    let channels = n_channels.min(u8::MAX as u16) as u8;
    let min_block_align = usize::from(channels) * sample_format.bytes_per_sample();
    if usize::from(block_align) < min_block_align {
        return Err(S2Error::Adapter(format!(
            "WASAPI mix format nBlockAlign ({block_align}) smaller than frame size ({min_block_align})"
        )));
    }

    Ok((channels, sample_rate_hz, block_align, sample_format))
}

/// Decodes raw WASAPI capture buffer bytes into interleaved normalized `f32` samples (`-1.0..=1.0`).
pub(crate) fn decode_wasapi_buffer(
    bytes: &[u8],
    frames: usize,
    channels: usize,
    format: WasapiSampleFormat,
    silent: bool,
) -> Vec<f32> {
    let total_samples = frames.saturating_mul(channels);
    if total_samples == 0 {
        return Vec::new();
    }
    if silent {
        return vec![0.0_f32; total_samples];
    }

    let mut out = Vec::with_capacity(total_samples);
    match format {
        WasapiSampleFormat::Float32 => {
            for &chunk in bytes.as_chunks::<4>().0.iter().take(total_samples) {
                let s = f32::from_ne_bytes(chunk);
                out.push(if s.is_finite() {
                    s.clamp(-1.0, 1.0)
                } else {
                    0.0
                });
            }
        }
        WasapiSampleFormat::Pcm16 => {
            for &chunk in bytes.as_chunks::<2>().0.iter().take(total_samples) {
                let v = i16::from_ne_bytes(chunk);
                out.push(f32::from(v) / 32_768.0_f32);
            }
        }
        WasapiSampleFormat::Pcm32 => {
            for &chunk in bytes.as_chunks::<4>().0.iter().take(total_samples) {
                let v = i32::from_ne_bytes(chunk);
                out.push((v as f32) / 2_147_483_648.0_f32);
            }
        }
    }
    out
}
