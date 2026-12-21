//! Native Windows Media Foundation H.264 video encoder (`CMSH264EncoderMFT`),
//! AAC-LC audio encoder (`AACMFTEncoder`), and optional `ffmpeg` MP3 fallback.
//!
//! Zero external crates — uses direct Media Foundation COM/MFT APIs via `windows = "0.61"`,
//! with RAII buffer locks, leak-free `MFT_OUTPUT_DATA_BUFFER` guards, and thread-local
//! COM MTA initialization so encoder sessions can be safely moved across worker threads.

use s2_engine::fmp4::{
    AacTrackConfig, H264TrackConfig, aac_lc_audio_specific_config, align_even_dims,
    annex_b_to_avcc, extract_sps_pps, f32_pcm_to_i16le_bytes, rgb24_to_nv12,
};
use s2_engine::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, S2Error, VideoEncoderSession,
};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::OnceLock;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::MediaFoundation::{
    AACMFTEncoder, CMSH264EncoderMFT, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame,
    CODECAPI_AVLowLatencyMode, ICodecAPI, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
    MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AAC_PAYLOAD_TYPE,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER,
    MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_MT_USER_DATA, MF_VERSION, MFAudioFormat_AAC,
    MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio,
    MFMediaType_Video, MFSTARTUP_NOSOCKET, MFStartup, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFVideoFormat_H264,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive, eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const H264_TIMESCALE: u32 = 90_000;
const AAC_FRAME_SAMPLES: usize = 1024;
const MP3_FRAME_SAMPLES: u32 = 1152;
const AAC_DEFAULT_AVG_BYTES_PER_SEC: u32 = 16_000; // 128 kbps

// ============================================================================
// Process-Wide Media Foundation & Thread-Local COM MTA Initialization
// ============================================================================

struct ThreadComGuard {
    should_uninit: bool,
}

impl ThreadComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: Standard per-thread COM apartment initialization (`COINIT_MULTITHREADED`).
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread is already initialized (e.g. STA); in-proc Both-threaded MFTs work fine.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("CoInitializeEx failed with HRESULT 0x{:08X}", hr.0 as u32))
        }
    }
}

impl Drop for ThreadComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired 1:1 with a successful `CoInitializeEx` on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

thread_local! {
    static THREAD_COM_GUARD: Result<ThreadComGuard, String> = ThreadComGuard::init();
}

static MF_STARTUP_ONCE: OnceLock<Result<(), String>> = OnceLock::new();

fn ensure_mf_and_com() -> Result<(), S2Error> {
    THREAD_COM_GUARD
        .try_with(|res| res.as_ref().map(|_| ()).map_err(Clone::clone))
        .map_err(|e| S2Error::Adapter(format!("COM thread-local init unavailable: {e}")))?
        .map_err(S2Error::Adapter)?;

    MF_STARTUP_ONCE
        .get_or_init(|| {
            // SAFETY: Process-wide one-time Media Foundation initialization (no Winsock init).
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
                .map_err(|e| format!("MFStartup failed: {e}"))
        })
        .as_ref()
        .map(|_| ())
        .map_err(|e| S2Error::Adapter(e.clone()))
}

// ============================================================================
// Shared Media Foundation RAII Helpers
// ============================================================================

/// Packs two `u32` values into a Media Foundation `UINT64` attribute (e.g. frame size/rate).
#[inline]
const fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

/// Leak-free RAII wrapper around `MFT_OUTPUT_DATA_BUFFER`, ensuring both `ManuallyDrop` COM
/// fields (`pSample` and `pEvents`) are always released on drop.
struct OwnedOutputBuffer(MFT_OUTPUT_DATA_BUFFER);

impl OwnedOutputBuffer {
    fn new(sample: Option<IMFSample>) -> Self {
        Self(MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        })
    }

    fn take_sample(&mut self) -> Option<IMFSample> {
        self.0.pSample.take()
    }
}

impl Drop for OwnedOutputBuffer {
    fn drop(&mut self) {
        // SAFETY: Each field is a valid `ManuallyDrop<Option<COM>>` dropped exactly once here.
        unsafe {
            ManuallyDrop::drop(&mut self.0.pSample);
            ManuallyDrop::drop(&mut self.0.pEvents);
        }
    }
}

/// RAII guard for `IMFMediaBuffer::Lock` / `Unlock`.
struct MfBufferLock<'a> {
    buf: &'a IMFMediaBuffer,
    ptr: *mut u8,
    max_len: u32,
    cur_len: u32,
}

impl<'a> MfBufferLock<'a> {
    fn lock(buf: &'a IMFMediaBuffer) -> Result<Self, S2Error> {
        let mut ptr = std::ptr::null_mut();
        let mut max_len = 0u32;
        let mut cur_len = 0u32;
        // SAFETY: `buf` is a valid `IMFMediaBuffer`; out-pointers are valid writable stack locals.
        unsafe { buf.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len)) }
            .map_err(|e| S2Error::Adapter(format!("IMFMediaBuffer::Lock failed: {e}")))?;
        Ok(Self {
            buf,
            ptr,
            max_len,
            cur_len,
        })
    }

    fn as_slice(&self) -> &[u8] {
        if self.ptr.is_null() || self.cur_len == 0 {
            &[]
        } else {
            // SAFETY: `Lock` guarantees `ptr` points to at least `cur_len` initialized readable bytes
            // until `Unlock` is called in `Drop`.
            unsafe { std::slice::from_raw_parts(self.ptr, self.cur_len as usize) }
        }
    }

    fn as_mut_capacity_slice(&mut self) -> &mut [u8] {
        if self.ptr.is_null() || self.max_len == 0 {
            &mut []
        } else {
            // SAFETY: `Lock` guarantees exclusive writable access to `max_len` bytes until `Unlock`.
            unsafe { std::slice::from_raw_parts_mut(self.ptr, self.max_len as usize) }
        }
    }
}

impl Drop for MfBufferLock<'_> {
    fn drop(&mut self) {
        // SAFETY: Paired 1:1 with a successful `IMFMediaBuffer::Lock`.
        unsafe {
            let _ = self.buf.Unlock();
        }
    }
}

fn create_sample_from_bytes(
    data: &[u8],
    pts_100ns: i64,
    dur_100ns: i64,
) -> Result<IMFSample, S2Error> {
    let byte_len = u32::try_from(data.len())
        .map_err(|_| S2Error::Adapter("MF sample buffer length exceeds u32::MAX".into()))?;
    // SAFETY: Media Foundation is initialized via `ensure_mf_and_com()`.
    let sample = unsafe { MFCreateSample() }
        .map_err(|e| S2Error::Adapter(format!("MFCreateSample failed: {e}")))?;
    let buffer = unsafe { MFCreateMemoryBuffer(byte_len.max(1)) }
        .map_err(|e| S2Error::Adapter(format!("MFCreateMemoryBuffer({byte_len}) failed: {e}")))?;

    if !data.is_empty() {
        {
            let mut locked = MfBufferLock::lock(&buffer)?;
            let dst = locked.as_mut_capacity_slice();
            if dst.len() < data.len() {
                return Err(S2Error::Adapter(format!(
                    "MFCreateMemoryBuffer returned {} B (< required {} B)",
                    dst.len(),
                    data.len()
                )));
            }
            dst[..data.len()].copy_from_slice(data);
        }
        // SAFETY: `byte_len` bytes were written into `buffer`.
        unsafe { buffer.SetCurrentLength(byte_len) }
            .map_err(|e| S2Error::Adapter(format!("IMFMediaBuffer::SetCurrentLength failed: {e}")))?;
    }

    // SAFETY: `buffer` is valid and owned by `sample` after `AddBuffer`.
    unsafe { sample.AddBuffer(&buffer) }
        .map_err(|e| S2Error::Adapter(format!("IMFSample::AddBuffer failed: {e}")))?;
    unsafe { sample.SetSampleTime(pts_100ns) }
        .map_err(|e| S2Error::Adapter(format!("IMFSample::SetSampleTime failed: {e}")))?;
    unsafe { sample.SetSampleDuration(dur_100ns) }
        .map_err(|e| S2Error::Adapter(format!("IMFSample::SetSampleDuration failed: {e}")))?;
    Ok(sample)
}

fn create_empty_output_sample(capacity: u32) -> Result<IMFSample, S2Error> {
    // SAFETY: Media Foundation is initialized via `ensure_mf_and_com()`.
    let sample = unsafe { MFCreateSample() }
        .map_err(|e| S2Error::Adapter(format!("MFCreateSample (output) failed: {e}")))?;
    let buffer = unsafe { MFCreateMemoryBuffer(capacity.max(4096)) }
        .map_err(|e| S2Error::Adapter(format!("MFCreateMemoryBuffer (output) failed: {e}")))?;
    unsafe { sample.AddBuffer(&buffer) }
        .map_err(|e| S2Error::Adapter(format!("IMFSample::AddBuffer (output) failed: {e}")))?;
    Ok(sample)
}

fn read_sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, S2Error> {
    // SAFETY: `sample` is a valid output `IMFSample` produced by `IMFTransform::ProcessOutput`.
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| S2Error::Adapter(format!("IMFSample::ConvertToContiguousBuffer failed: {e}")))?;
    let locked = MfBufferLock::lock(&buffer)?;
    Ok(locked.as_slice().to_vec())
}

fn query_output_stream_mode(mft: &IMFTransform, min_buf_bytes: u32) -> Result<(bool, u32), S2Error> {
    // SAFETY: `mft` has both input and output media types configured on stream 0.
    let info = unsafe { mft.GetOutputStreamInfo(0) }
        .map_err(|e| S2Error::Adapter(format!("IMFTransform::GetOutputStreamInfo failed: {e}")))?;
    let provides_flags = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
    let mft_provides_samples = (info.dwFlags & provides_flags) != 0;
    let buf_size = info.cbSize.max(min_buf_bytes);
    Ok((mft_provides_samples, buf_size))
}

fn read_blob_attribute(
    media_type: &IMFMediaType,
    key: &windows::core::GUID,
) -> Option<Vec<u8>> {
    // SAFETY: `media_type` inherits `IMFAttributes`; `GetBlobSize` + `GetBlob` copy the attribute bytes.
    let size = unsafe { media_type.GetBlobSize(key) }.ok()? as usize;
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    unsafe { media_type.GetBlob(key, &mut buf, None) }.ok()?;
    Some(buf)
}

/// Wrapper marking an owned `IMFTransform` + optional `ICodecAPI` as `Send` for exclusive
/// `&mut self` use across MTA worker threads.
struct SendMft {
    mft: IMFTransform,
    codec_api: Option<ICodecAPI>,
}

// SAFETY: `CMSH264EncoderMFT` and `AACMFTEncoder` are free/both-threaded Windows Media Foundation
// in-proc COM objects. All methods on `MfH264Encoder` and `MfAacEncoder` that touch `mft` or
// `codec_api` require `&mut self` (never concurrent `&self`), and invoke `ensure_mf_and_com()`.
unsafe impl Send for SendMft {}

// ============================================================================
// 1. Windows Media Foundation H.264 Encoder (`CMSH264EncoderMFT`)
// ============================================================================

/// Native Windows Media Foundation H.264 video encoder (`windows/mf-h264`).
///
/// Accepts packed RGB24 frames, converts to BT.709 limited-range NV12, encodes via the built-in
/// `CMSH264EncoderMFT` with low-latency tuning, and outputs AVCC length-prefixed access units.
pub struct MfH264Encoder {
    inner: SendMft,
    width: u32,
    height: u32,
    fps: u32,
    mft_provides_samples: bool,
    output_buf_size: u32,
    pts_100ns: i64,
    track_config: H264TrackConfig,
    pending_durations_90k: VecDeque<u32>,
    pending_outputs: VecDeque<EncodedVideoChunk>,
}

impl MfH264Encoder {
    /// Creates and configures a Windows Media Foundation H.264 encoder for `(width, height, fps)`.
    pub fn new(width: u32, height: u32, fps: u32) -> Result<Self, S2Error> {
        ensure_mf_and_com()?;

        if width == 0 || height == 0 {
            return Err(S2Error::Adapter(format!(
                "invalid H.264 video dimensions ({width}x{height})"
            )));
        }

        let fps = fps.clamp(1, 120);
        let (enc_w, enc_h) = align_even_dims(width, height);
        let target_bitrate = ((u64::from(enc_w) * u64::from(enc_h) * u64::from(fps)) / 4)
            .clamp(400_000, 8_000_000) as u32;

        // SAFETY: COM + MF are initialized; `CMSH264EncoderMFT` is built into Windows 10/11.
        let mft: IMFTransform =
            unsafe { CoCreateInstance(&CMSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| S2Error::Adapter(format!("CoCreateInstance(CMSH264EncoderMFT) failed: {e}")))?;

        // 1. Configure OUTPUT type FIRST (required by Windows H.264 MFT).
        let out_type = unsafe { MFCreateMediaType() }
            .map_err(|e| S2Error::Adapter(format!("MFCreateMediaType(H264 out) failed: {e}")))?;
        (|| -> windows::core::Result<()> {
            unsafe {
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
                out_type.SetUINT32(&MF_MT_AVG_BITRATE, target_bitrate)?;
                out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(enc_w, enc_h))?;
                out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))?;
                out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
                mft.SetOutputType(0, &out_type, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| {
            S2Error::Adapter(format!(
                "H.264 MFT SetOutputType({enc_w}x{enc_h}@{fps}fps, {target_bitrate} bps) failed: {e}"
            ))
        })?;

        // 2. Configure INPUT type SECOND (NV12 progressive matching output geometry/fps).
        let in_type = unsafe { MFCreateMediaType() }
            .map_err(|e| S2Error::Adapter(format!("MFCreateMediaType(NV12 in) failed: {e}")))?;
        (|| -> windows::core::Result<()> {
            unsafe {
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(enc_w, enc_h))?;
                in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))?;
                mft.SetInputType(0, &in_type, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| {
            S2Error::Adapter(format!(
                "H.264 MFT SetInputType(NV12 {enc_w}x{enc_h}@{fps}fps) failed: {e}"
            ))
        })?;

        // 3. Best-effort low-latency & GOP tuning via ICodecAPI.
        let codec_api: Option<ICodecAPI> = mft.cast().ok();
        if let Some(ref api) = codec_api {
            let low_latency = VARIANT::from(true);
            let gop_size = VARIANT::from(fps.clamp(15, 60));
            // SAFETY: Best-effort codec hints; ignore failures if encoder variant rejects them.
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
                let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop_size);
            }
        }

        // 4. Notify streaming start.
        (|| -> windows::core::Result<()> {
            unsafe {
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| S2Error::Adapter(format!("H.264 MFT start streaming failed: {e}")))?;

        let min_buf = enc_w.saturating_mul(enc_h).max(256 * 1024);
        let (mft_provides_samples, output_buf_size) = query_output_stream_mode(&mft, min_buf)?;

        let mut encoder = Self {
            inner: SendMft { mft, codec_api },
            width: enc_w,
            height: enc_h,
            fps,
            mft_provides_samples,
            output_buf_size,
            pts_100ns: 0,
            track_config: H264TrackConfig {
                width: enc_w,
                height: enc_h,
                timescale: H264_TIMESCALE,
                sps: Vec::new(),
                pps: Vec::new(),
            },
            pending_durations_90k: VecDeque::new(),
            pending_outputs: VecDeque::new(),
        };

        // 5. Extract SPS/PPS immediately so `track_config()` is valid before `Fmp4Muxer::init_segment()`.
        encoder.populate_sps_pps()?;

        Ok(encoder)
    }

    fn read_sps_pps_from_current_output_type(&self) -> Option<(Vec<u8>, Vec<u8>)> {
        let out_type = unsafe { self.inner.mft.GetOutputCurrentType(0) }.ok()?;
        let seq_hdr = read_blob_attribute(&out_type, &MF_MT_MPEG_SEQUENCE_HEADER)?;
        let (sps, pps) = extract_sps_pps(&seq_hdr);
        match (sps, pps) {
            (Some(s), Some(p)) if s.len() >= 4 && !p.is_empty() => Some((s, p)),
            _ => None,
        }
    }

    fn populate_sps_pps(&mut self) -> Result<(), S2Error> {
        if let Some((sps, pps)) = self.read_sps_pps_from_current_output_type() {
            self.track_config.sps = sps;
            self.track_config.pps = pps;
            return Ok(());
        }

        // Fallback: encode bootstrap black NV12 frame(s) to extract SPS + PPS from bitstream or
        // updated output type, then flush cleanly so frame 0 of the real stream starts at PTS=0.
        let y_len = (self.width as usize) * (self.height as usize);
        let uv_len = y_len / 2;
        let mut blank_nv12 = vec![16u8; y_len + uv_len];
        blank_nv12[y_len..].fill(128u8);

        let frame_dur_100ns = 10_000_000_i64 / i64::from(self.fps.max(1));
        let mut found_sps: Option<Vec<u8>> = None;
        let mut found_pps: Option<Vec<u8>> = None;

        for idx in 0..8_i64 {
            let sample = create_sample_from_bytes(
                &blank_nv12,
                idx * frame_dur_100ns,
                frame_dur_100ns,
            )?;
            // SAFETY: Valid NV12 sample matching configured input type.
            let _ = unsafe { self.inner.mft.ProcessInput(0, &sample, 0) };

            for annex_b in self.drain_raw_outputs()? {
                let (sps, pps) = extract_sps_pps(&annex_b);
                if found_sps.is_none() {
                    found_sps = sps;
                }
                if found_pps.is_none() {
                    found_pps = pps;
                }
            }

            if (found_sps.is_none() || found_pps.is_none())
                && let Some((sps, pps)) = self.read_sps_pps_from_current_output_type()
            {
                found_sps = Some(sps);
                found_pps = Some(pps);
            }

            if found_sps.as_ref().is_some_and(|s| s.len() >= 4)
                && found_pps.as_ref().is_some_and(|p| !p.is_empty())
            {
                break;
            }
        }

        // Flush bootstrap state so real user frames begin cleanly with an IDR at PTS = 0.
        unsafe {
            let _ = self.inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self
                .inner
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }

        match (found_sps, found_pps) {
            (Some(sps), Some(pps)) if sps.len() >= 4 && !pps.is_empty() => {
                self.track_config.sps = sps;
                self.track_config.pps = pps;
                Ok(())
            }
            _ => Err(S2Error::Adapter(
                "Windows H.264 MFT failed to produce valid SPS/PPS sequence headers".into(),
            )),
        }
    }

    fn handle_stream_change(&mut self) -> Result<(), S2Error> {
        // SAFETY: On `MF_E_TRANSFORM_STREAM_CHANGE`, query the updated available output type
        // (index 0) and re-apply it via `SetOutputType`, then refresh output stream info.
        let new_type = unsafe { self.inner.mft.GetOutputAvailableType(0, 0) }
            .or_else(|_| unsafe { self.inner.mft.GetOutputCurrentType(0) })
            .map_err(|e| S2Error::Adapter(format!("H.264 MFT stream change GetOutputType failed: {e}")))?;
        unsafe { self.inner.mft.SetOutputType(0, &new_type, 0) }
            .map_err(|e| S2Error::Adapter(format!("H.264 MFT stream change SetOutputType failed: {e}")))?;
        let min_buf = self.width.saturating_mul(self.height).max(256 * 1024);
        let (provides, buf_size) = query_output_stream_mode(&self.inner.mft, min_buf)?;
        self.mft_provides_samples = provides;
        self.output_buf_size = buf_size;
        if (self.track_config.sps.len() < 4 || self.track_config.pps.is_empty())
            && let Some((sps, pps)) = self.read_sps_pps_from_current_output_type()
        {
            self.track_config.sps = sps;
            self.track_config.pps = pps;
        }
        Ok(())
    }

    fn drain_raw_outputs(&mut self) -> Result<Vec<Vec<u8>>, S2Error> {
        let mut out_packets = Vec::new();
        for _ in 0..64 {
            let caller_sample = if self.mft_provides_samples {
                None
            } else {
                Some(create_empty_output_sample(self.output_buf_size)?)
            };
            let mut out_buf = OwnedOutputBuffer::new(caller_sample);
            let mut status = 0u32;

            // SAFETY: Single-element slice referencing `out_buf.0`; `OwnedOutputBuffer::drop`
            // guarantees cleanup of `pSample` and `pEvents`.
            let res = unsafe {
                self.inner
                    .mft
                    .ProcessOutput(0, std::slice::from_mut(&mut out_buf.0), &mut status)
            };

            match res {
                Ok(()) => {
                    if let Some(sample) = out_buf.take_sample() {
                        let bytes = read_sample_bytes(&sample)?;
                        if !bytes.is_empty() {
                            out_packets.push(bytes);
                        }
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.handle_stream_change()?;
                    continue;
                }
                Err(e) => {
                    return Err(S2Error::Adapter(format!(
                        "H.264 MFT ProcessOutput failed: {e}"
                    )));
                }
            }
        }
        Ok(out_packets)
    }

    fn drain_encoded_chunks(&mut self, fallback_duration_90k: u32) -> Result<(), S2Error> {
        for annex_b in self.drain_raw_outputs()? {
            if self.track_config.sps.len() < 4 || self.track_config.pps.is_empty() {
                let (sps, pps) = extract_sps_pps(&annex_b);
                if let (Some(s), Some(p)) = (sps, pps)
                    && s.len() >= 4
                    && !p.is_empty()
                {
                    self.track_config.sps = s;
                    self.track_config.pps = p;
                }
            }

            let (avcc, is_keyframe) = annex_b_to_avcc(&annex_b);
            if !avcc.is_empty() {
                let duration_90k = self
                    .pending_durations_90k
                    .pop_front()
                    .unwrap_or(fallback_duration_90k);
                self.pending_outputs.push_back(EncodedVideoChunk {
                    avcc,
                    is_keyframe,
                    duration_90k,
                });
            }
        }
        Ok(())
    }
}

impl VideoEncoderSession for MfH264Encoder {
    fn encoder_name(&self) -> &'static str {
        "windows/mf-h264"
    }

    fn track_config(&self) -> H264TrackConfig {
        self.track_config.clone()
    }

    fn encode_rgb(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        duration_90k: u32,
        force_keyframe: bool,
    ) -> Result<Option<EncodedVideoChunk>, S2Error> {
        ensure_mf_and_com()?;

        let (aligned_w, aligned_h) = align_even_dims(width, height);
        if aligned_w != self.width || aligned_h != self.height {
            return Err(S2Error::Adapter(format!(
                "H.264 encoder frame size mismatch: expected {}x{}, got {}x{} (aligned {}x{})",
                self.width, self.height, width, height, aligned_w, aligned_h
            )));
        }

        if force_keyframe && let Some(ref api) = self.inner.codec_api {
            let force = VARIANT::from(1u32);
            // SAFETY: Best-effort keyframe request via `ICodecAPI::SetValue`.
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &force);
            }
        }

        let nv12 = rgb24_to_nv12(rgb, width, height);
        let dur_90k = duration_90k.max(1);
        let dur_100ns = (i64::from(dur_90k) * 10_000_000) / i64::from(H264_TIMESCALE);
        let sample = create_sample_from_bytes(&nv12, self.pts_100ns, dur_100ns.max(1))?;
        self.pts_100ns = self.pts_100ns.saturating_add(dur_100ns.max(1));
        self.pending_durations_90k.push_back(dur_90k);

        // Feed input; if MFT is full (`MF_E_NOTACCEPTING`), drain first then retry once.
        let feed_res = unsafe { self.inner.mft.ProcessInput(0, &sample, 0) };
        match feed_res {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.drain_encoded_chunks(dur_90k)?;
                unsafe { self.inner.mft.ProcessInput(0, &sample, 0) }
                    .map_err(|e2| S2Error::Adapter(format!("H.264 MFT ProcessInput retry failed: {e2}")))?;
            }
            Err(e) => {
                return Err(S2Error::Adapter(format!(
                    "H.264 MFT ProcessInput failed: {e}"
                )));
            }
        }

        self.drain_encoded_chunks(dur_90k)?;
        Ok(self.pending_outputs.pop_front())
    }

    fn flush(&mut self) -> Result<Vec<EncodedVideoChunk>, S2Error> {
        ensure_mf_and_com()?;

        let default_dur = (H264_TIMESCALE / self.fps.max(1)).max(1);
        // SAFETY: Signals end-of-stream drain to emit any buffered video frames.
        unsafe {
            let _ = self.inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
        self.drain_encoded_chunks(default_dur)?;
        Ok(self.pending_outputs.drain(..).collect())
    }
}

// ============================================================================
// 2. Windows Media Foundation AAC-LC Encoder (`AACMFTEncoder`)
// ============================================================================

/// Native Windows Media Foundation AAC-LC audio encoder (`windows/mf-aac`).
///
/// Accepts interleaved `f32` PCM samples, normalizes to MFT-supported 44.1/48 kHz mono/stereo
/// 16-bit PCM, buffers on exact 1024-sample AAC frame boundaries, and emits raw AAC-LC access
/// units (without ADTS headers) suitable for fMP4 `mp4a` tracks or ADTS wrapping.
pub struct MfAacEncoder {
    inner: SendMft,
    input_sample_rate: u32,
    input_channels: u16,
    mft_sample_rate: u32,
    mft_channels: u16,
    mft_provides_samples: bool,
    output_buf_size: u32,
    pts_100ns: i64,
    pcm_fifo: Vec<u8>,
    frame_bytes: usize,
    track_config: AacTrackConfig,
}

impl MfAacEncoder {
    /// Creates and configures a Windows Media Foundation AAC-LC encoder.
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, S2Error> {
        ensure_mf_and_com()?;

        if sample_rate == 0 || channels == 0 {
            return Err(S2Error::Adapter(format!(
                "invalid AAC audio parameters ({sample_rate} Hz, {channels} ch)"
            )));
        }

        // Windows `AACMFTEncoder` natively accepts 44100 or 48000 Hz and 1 or 2 channels.
        let mft_sample_rate: u32 = match sample_rate {
            44_100 => 44_100,
            48_000 => 48_000,
            _ => 48_000,
        };
        let mft_channels: u16 = if channels == 1 { 1 } else { 2 };

        // SAFETY: COM + MF are initialized; `AACMFTEncoder` is built into Windows 10/11.
        let mft: IMFTransform =
            unsafe { CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| S2Error::Adapter(format!("CoCreateInstance(AACMFTEncoder) failed: {e}")))?;

        let block_align = u32::from(mft_channels) * 2;
        let pcm_avg_bytes_per_sec = mft_sample_rate.saturating_mul(block_align);

        // 1. Configure INPUT type FIRST (16-bit PCM).
        let in_type = unsafe { MFCreateMediaType() }
            .map_err(|e| S2Error::Adapter(format!("MFCreateMediaType(PCM in) failed: {e}")))?;
        (|| -> windows::core::Result<()> {
            unsafe {
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, mft_sample_rate)?;
                in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(mft_channels))?;
                in_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
                in_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, pcm_avg_bytes_per_sec)?;
                mft.SetInputType(0, &in_type, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| {
            S2Error::Adapter(format!(
                "AAC MFT SetInputType(PCM {mft_sample_rate}Hz {mft_channels}ch) failed: {e}"
            ))
        })?;

        // 2. Configure OUTPUT type SECOND (raw AAC-LC frames, payload type 0 = no ADTS header).
        let out_type = unsafe { MFCreateMediaType() }
            .map_err(|e| S2Error::Adapter(format!("MFCreateMediaType(AAC out) failed: {e}")))?;
        (|| -> windows::core::Result<()> {
            unsafe {
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, mft_sample_rate)?;
                out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(mft_channels))?;
                out_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_DEFAULT_AVG_BYTES_PER_SEC)?;
                out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                out_type.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
                mft.SetOutputType(0, &out_type, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| {
            S2Error::Adapter(format!(
                "AAC MFT SetOutputType(AAC-LC {mft_sample_rate}Hz {mft_channels}ch) failed: {e}"
            ))
        })?;

        // 3. Extract `AudioSpecificConfig` from `MF_MT_USER_DATA` (bytes 12.. after HEAACWAVEINFO),
        //    falling back cleanly to ISO/IEC 14496-3 builder if absent.
        let audio_specific_config = unsafe { mft.GetOutputCurrentType(0) }
            .ok()
            .and_then(|t| read_blob_attribute(&t, &MF_MT_USER_DATA))
            .and_then(|blob| (blob.len() > 12).then(|| blob[12..].to_vec()))
            .filter(|asc| !asc.is_empty())
            .unwrap_or_else(|| aac_lc_audio_specific_config(mft_sample_rate, mft_channels).to_vec());

        // 4. Start streaming.
        (|| -> windows::core::Result<()> {
            unsafe {
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| S2Error::Adapter(format!("AAC MFT start streaming failed: {e}")))?;

        let (mft_provides_samples, output_buf_size) = query_output_stream_mode(&mft, 8192)?;
        let frame_bytes = AAC_FRAME_SAMPLES * usize::from(mft_channels) * 2;

        Ok(Self {
            inner: SendMft {
                mft,
                codec_api: None,
            },
            input_sample_rate: sample_rate,
            input_channels: channels,
            mft_sample_rate,
            mft_channels,
            mft_provides_samples,
            output_buf_size,
            pts_100ns: 0,
            pcm_fifo: Vec::with_capacity(frame_bytes * 2),
            frame_bytes,
            track_config: AacTrackConfig {
                sample_rate: mft_sample_rate,
                channels: mft_channels,
                audio_specific_config,
            },
        })
    }

    fn drain_aac_outputs(&mut self, out: &mut Vec<EncodedAudioChunk>) -> Result<(), S2Error> {
        for _ in 0..64 {
            let caller_sample = if self.mft_provides_samples {
                None
            } else {
                Some(create_empty_output_sample(self.output_buf_size)?)
            };
            let mut out_buf = OwnedOutputBuffer::new(caller_sample);
            let mut status = 0u32;

            // SAFETY: Single-element output buffer guarded by `OwnedOutputBuffer`.
            let res = unsafe {
                self.inner
                    .mft
                    .ProcessOutput(0, std::slice::from_mut(&mut out_buf.0), &mut status)
            };

            match res {
                Ok(()) => {
                    if let Some(sample) = out_buf.take_sample() {
                        let data = read_sample_bytes(&sample)?;
                        if !data.is_empty() {
                            out.push(EncodedAudioChunk {
                                data,
                                sample_count: AAC_FRAME_SAMPLES as u32,
                            });
                        }
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    if let Ok(new_type) = unsafe { self.inner.mft.GetOutputAvailableType(0, 0) } {
                        let _ = unsafe { self.inner.mft.SetOutputType(0, &new_type, 0) };
                        if let Ok((provides, buf_size)) =
                            query_output_stream_mode(&self.inner.mft, 8192)
                        {
                            self.mft_provides_samples = provides;
                            self.output_buf_size = buf_size;
                        }
                    }
                    continue;
                }
                Err(e) => {
                    return Err(S2Error::Adapter(format!(
                        "AAC MFT ProcessOutput failed: {e}"
                    )));
                }
            }
        }
        Ok(())
    }
}

fn downmix_channels_f32(samples: &[f32], src_ch: usize, dst_ch: usize) -> Vec<f32> {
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
        } else if src_ch == 1 {
            out.push(frame[0]);
            out.push(frame[0]);
        } else {
            out.push(frame[0]);
            out.push(frame[1]);
        }
    }
    out
}

fn resample_linear_f32(samples: &[f32], channels: usize, src_sr: u32, dst_sr: u32) -> Vec<f32> {
    let ch = channels.max(1);
    if src_sr == dst_sr || src_sr == 0 || dst_sr == 0 || samples.len() < ch {
        return samples.to_vec();
    }
    let src_frames = samples.len() / ch;
    let dst_frames = ((src_frames as u64) * u64::from(dst_sr))
        .div_ceil(u64::from(src_sr))
        .max(1) as usize;
    let ratio = f64::from(src_sr) / f64::from(dst_sr);
    let mut out = Vec::with_capacity(dst_frames * ch);
    for df in 0..dst_frames {
        let pos = (df as f64) * ratio;
        let i0 = (pos.floor() as usize).min(src_frames - 1);
        let i1 = (i0 + 1).min(src_frames - 1);
        let frac = (pos - (i0 as f64)) as f32;
        for c in 0..ch {
            let a = samples[i0 * ch + c];
            let b = samples[i1 * ch + c];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

impl AudioEncoderSession for MfAacEncoder {
    fn encoder_name(&self) -> &'static str {
        "windows/mf-aac"
    }

    fn track_config(&self) -> AacTrackConfig {
        self.track_config.clone()
    }

    fn encode_pcm(
        &mut self,
        interleaved_f32: &[f32],
        gain: f32,
    ) -> Result<Vec<EncodedAudioChunk>, S2Error> {
        ensure_mf_and_com()?;

        if interleaved_f32.is_empty() {
            return Ok(Vec::new());
        }

        let pcm_bytes = if self.input_channels == self.mft_channels
            && self.input_sample_rate == self.mft_sample_rate
        {
            f32_pcm_to_i16le_bytes(interleaved_f32, gain)
        } else {
            let ch_norm = downmix_channels_f32(
                interleaved_f32,
                usize::from(self.input_channels),
                usize::from(self.mft_channels),
            );
            let sr_norm = resample_linear_f32(
                &ch_norm,
                usize::from(self.mft_channels),
                self.input_sample_rate,
                self.mft_sample_rate,
            );
            f32_pcm_to_i16le_bytes(&sr_norm, gain)
        };

        self.pcm_fifo.extend_from_slice(&pcm_bytes);

        let mut chunks = Vec::new();
        let dur_100ns =
            ((AAC_FRAME_SAMPLES as i64) * 10_000_000) / i64::from(self.mft_sample_rate);

        let mut offset = 0usize;
        while self.pcm_fifo.len().saturating_sub(offset) >= self.frame_bytes {
            let frame_slice = &self.pcm_fifo[offset..offset + self.frame_bytes];
            let sample = create_sample_from_bytes(frame_slice, self.pts_100ns, dur_100ns)?;
            self.pts_100ns = self.pts_100ns.saturating_add(dur_100ns);
            offset += self.frame_bytes;

            let feed_res = unsafe { self.inner.mft.ProcessInput(0, &sample, 0) };
            match feed_res {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.drain_aac_outputs(&mut chunks)?;
                    unsafe { self.inner.mft.ProcessInput(0, &sample, 0) }.map_err(|e2| {
                        S2Error::Adapter(format!("AAC MFT ProcessInput retry failed: {e2}"))
                    })?;
                }
                Err(e) => {
                    return Err(S2Error::Adapter(format!(
                        "AAC MFT ProcessInput failed: {e}"
                    )));
                }
            }

            self.drain_aac_outputs(&mut chunks)?;
        }

        if offset > 0 {
            self.pcm_fifo.drain(..offset);
        }

        Ok(chunks)
    }
}

// ============================================================================
// 3. Optional `ffmpeg` MP3 Audio Encoder Fallback
// ============================================================================

static FFMPEG_PATH_ONCE: OnceLock<Option<PathBuf>> = OnceLock::new();

fn find_ffmpeg_on_path() -> Option<PathBuf> {
    FFMPEG_PATH_ONCE
        .get_or_init(|| {
            let path_var = std::env::var_os("PATH")?;
            for dir in std::env::split_paths(&path_var) {
                for candidate in ["ffmpeg.exe", "ffmpeg"] {
                    let full = dir.join(candidate);
                    if full.is_file() {
                        return Some(full);
                    }
                }
            }
            None
        })
        .clone()
}

/// Returns `true` if `ffmpeg` is available on `PATH` for optional MP3 encoding.
pub fn is_ffmpeg_available() -> bool {
    find_ffmpeg_on_path().is_some()
}

struct FfmpegMp3Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    sample_rate: u32,
    channels: u16,
}

impl FfmpegMp3Encoder {
    fn open(sample_rate: u32, channels: u16) -> Result<Self, S2Error> {
        let Some(ffmpeg_path) = find_ffmpeg_on_path() else {
            return Err(S2Error::CapabilityUnavailable {
                namespace: "media.codec.mp3".into(),
                host: "windows".into(),
                reason: "MP3 audio encoder requires `ffmpeg` on PATH (not installed); use sibling formats `audio/aac` (`windows/mf-aac`) or `audio/wav` (`rust/wav`)".into(),
                siblings: vec!["audio/aac".into(), "audio/wav".into()],
            });
        };

        let sr = sample_rate.max(8_000).to_string();
        let ch = channels.clamp(1, 2).to_string();
        let mut child = Command::new(&ffmpeg_path)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "s16le",
                "-ar",
                &sr,
                "-ac",
                &ch,
                "-i",
                "pipe:0",
                "-f",
                "mp3",
                "-b:a",
                "192k",
                "-flush_packets",
                "1",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| S2Error::Adapter(format!("failed to spawn ffmpeg MP3 encoder: {e}")))?;

        let stdin = child.stdin.take();
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| S2Error::Adapter("ffmpeg MP3 encoder stdout pipe unavailable".into()))?;

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let reader = std::thread::Builder::new()
            .name("s2-ffmpeg-mp3-stdout".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|e| {
                S2Error::Adapter(format!("failed to spawn ffmpeg MP3 reader thread: {e}"))
            })?;

        Ok(Self {
            child,
            stdin,
            rx,
            reader: Some(reader),
            sample_rate: sample_rate.max(8_000),
            channels: channels.clamp(1, 2),
        })
    }
}

impl AudioEncoderSession for FfmpegMp3Encoder {
    fn encoder_name(&self) -> &'static str {
        "ffmpeg/mp3"
    }

    fn track_config(&self) -> AacTrackConfig {
        AacTrackConfig {
            sample_rate: self.sample_rate,
            channels: self.channels,
            audio_specific_config: Vec::new(),
        }
    }

    fn encode_pcm(
        &mut self,
        interleaved_f32: &[f32],
        gain: f32,
    ) -> Result<Vec<EncodedAudioChunk>, S2Error> {
        if interleaved_f32.is_empty() {
            return Ok(Vec::new());
        }
        let pcm = f32_pcm_to_i16le_bytes(interleaved_f32, gain);
        if let Some(ref mut stdin) = self.stdin {
            stdin
                .write_all(&pcm)
                .and_then(|()| stdin.flush())
                .map_err(|e| S2Error::Adapter(format!("ffmpeg MP3 stdin write failed: {e}")))?;
        }

        let mut out = Vec::new();
        while let Ok(bytes) = self.rx.try_recv() {
            if !bytes.is_empty() {
                out.push(EncodedAudioChunk {
                    data: bytes,
                    sample_count: MP3_FRAME_SAMPLES,
                });
            }
        }
        Ok(out)
    }
}

impl Drop for FfmpegMp3Encoder {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

// ============================================================================
// Public Adapter Entry Points
// ============================================================================

/// Opens a native Windows Media Foundation H.264 encoder session (`windows/mf-h264`).
pub fn open_h264_encoder(
    width: u32,
    height: u32,
    fps: u32,
) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
    Ok(Box::new(MfH264Encoder::new(width, height, fps)?))
}

/// Opens a native Windows Media Foundation AAC-LC encoder session (`windows/mf-aac`).
pub fn open_aac_encoder(
    sample_rate: u32,
    channels: u16,
) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
    Ok(Box::new(MfAacEncoder::new(sample_rate, channels)?))
}

/// Opens an optional `ffmpeg` MP3 encoder session (`ffmpeg/mp3`), or returns
/// `S2Error::CapabilityUnavailable` listing sibling formats `audio/aac` and `audio/wav`.
pub fn open_mp3_encoder(
    sample_rate: u32,
    channels: u16,
) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
    Ok(Box::new(FfmpegMp3Encoder::open(sample_rate, channels)?))
}

// ============================================================================
// Live Windows Media Foundation Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use s2_engine::fmp4::{Fmp4Muxer, Fmp4Sample};

    fn parse_top_level_boxes(data: &[u8]) -> Vec<[u8; 4]> {
        let mut boxes = Vec::new();
        let mut pos = 0usize;
        while pos + 8 <= data.len() {
            let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            let fourcc: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
            if size < 8 || pos + size > data.len() {
                break;
            }
            boxes.push(fourcc);
            pos += size;
        }
        boxes
    }

    fn contains_fourcc(haystack: &[u8], needle: &[u8; 4]) -> bool {
        haystack.windows(4).any(|w| w == needle)
    }

    #[test]
    fn live_mf_h264_and_aac_mux_playable_fmp4() {
        let w = 256u32;
        let h = 144u32;
        let fps = 30u32;
        let sample_rate = 48_000u32;
        let channels = 2u16;

        let mut h264 = MfH264Encoder::new(w, h, fps).expect("open real MfH264Encoder(256,144,30)");
        assert_eq!(h264.encoder_name(), "windows/mf-h264");
        let vcfg = h264.track_config();
        assert_eq!(vcfg.width, w);
        assert_eq!(vcfg.height, h);
        assert_eq!(vcfg.timescale, 90_000);
        assert!(
            vcfg.sps.len() >= 4,
            "expected valid SPS (>= 4 bytes), got {} bytes",
            vcfg.sps.len()
        );
        assert!(
            !vcfg.pps.is_empty(),
            "expected non-empty PPS, got {} bytes",
            vcfg.pps.len()
        );

        let mut aac = MfAacEncoder::new(sample_rate, channels)
            .expect("open real MfAacEncoder(48000, 2)");
        assert_eq!(aac.encoder_name(), "windows/mf-aac");
        let acfg = aac.track_config();
        assert_eq!(acfg.sample_rate, sample_rate);
        assert_eq!(acfg.channels, channels);
        assert!(
            acfg.audio_specific_config.len() >= 2,
            "expected valid AudioSpecificConfig, got {:?}",
            acfg.audio_specific_config
        );

        // Encode 15 synthetic RGB24 frames (with animated color bar + forced keyframe on frame #8).
        let frame_dur_90k = 90_000 / fps;
        let mut video_chunks = Vec::new();
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for frame_idx in 0..15u32 {
            for y in 0..h {
                for x in 0..w {
                    let idx = ((y * w + x) * 3) as usize;
                    rgb[idx] = ((x + frame_idx * 17) & 0xFF) as u8;
                    rgb[idx + 1] = ((y + frame_idx * 9) & 0xFF) as u8;
                    rgb[idx + 2] = ((frame_idx * 23) & 0xFF) as u8;
                }
            }
            let force_kf = frame_idx == 7; // 1-based frame #8
            if let Some(chunk) = h264
                .encode_rgb(&rgb, w, h, frame_dur_90k, force_kf)
                .expect("H.264 encode_rgb")
            {
                video_chunks.push(chunk);
            }
        }
        let flushed = h264.flush().expect("H.264 flush");
        video_chunks.extend(flushed);

        assert!(
            video_chunks.len() >= 10,
            "expected encoded H.264 chunks from 15 frames, got {}",
            video_chunks.len()
        );
        let keyframe_count = video_chunks.iter().filter(|c| c.is_keyframe).count();
        assert!(
            keyframe_count >= 2,
            "expected at least 2 keyframes (frame 1 + forced keyframe #8), got {keyframe_count}"
        );

        // Encode 10 real 1024-sample stereo 440 Hz sine-wave PCM chunks via MfAacEncoder.
        let mut audio_chunks = Vec::new();
        let mut phase = 0.0_f64;
        let step = 2.0 * std::f64::consts::PI * 440.0 / f64::from(sample_rate);
        for _ in 0..10 {
            let mut pcm = Vec::with_capacity(AAC_FRAME_SAMPLES * usize::from(channels));
            for _ in 0..AAC_FRAME_SAMPLES {
                let s = (phase.sin() * 0.4) as f32;
                pcm.push(s);
                pcm.push(s);
                phase += step;
            }
            let emitted = aac.encode_pcm(&pcm, 1.0).expect("AAC encode_pcm");
            audio_chunks.extend(emitted);
        }
        assert!(
            !audio_chunks.is_empty(),
            "expected AAC-LC chunks from 10x1024 PCM frames"
        );
        let total_aac_bytes: usize = audio_chunks.iter().map(|c| c.data.len()).sum();
        assert!(total_aac_bytes > 0);

        // Mux into a standards-compliant fragmented MP4 (`ftyp` + `moov` + `moof` + `mdat`).
        let mut muxer =
            Fmp4Muxer::new(Some(vcfg.clone()), Some(acfg.clone())).expect("Fmp4Muxer::new");
        let init_seg = muxer.init_segment();
        assert!(contains_fourcc(&init_seg, b"avcC"), "init segment missing avcC");
        assert!(contains_fourcc(&init_seg, b"esds"), "init segment missing esds");

        let video_samples: Vec<Fmp4Sample> = video_chunks
            .iter()
            .map(|c| Fmp4Sample {
                data: c.avcc.clone(),
                duration: c.duration_90k,
                is_sync: c.is_keyframe,
            })
            .collect();
        let audio_samples: Vec<Fmp4Sample> = audio_chunks
            .iter()
            .map(|c| Fmp4Sample {
                data: c.data.clone(),
                duration: c.sample_count,
                is_sync: true,
            })
            .collect();

        let media_frag = muxer
            .mux_av_fragment(&video_samples, &audio_samples)
            .expect("mux_av_fragment");

        let mut mp4 = Vec::with_capacity(init_seg.len() + media_frag.len());
        mp4.extend_from_slice(&init_seg);
        mp4.extend_from_slice(&media_frag);

        let top_boxes = parse_top_level_boxes(&mp4);
        assert_eq!(
            top_boxes,
            vec![*b"ftyp", *b"moov", *b"moof", *b"mdat"],
            "expected valid fMP4 box sequence [ftyp, moov, moof, mdat], got {top_boxes:?}"
        );

        let total_video_bytes: usize = video_chunks.iter().map(|c| c.avcc.len()).sum();
        eprintln!(
            "[MF live fMP4] SPS={} B | PPS={} B | ASC={} B ({:02X?}) | video={} chunks ({} keyframes, {} B) | aac={} chunks ({} B) | init={} B | total_mp4={} B",
            vcfg.sps.len(),
            vcfg.pps.len(),
            acfg.audio_specific_config.len(),
            acfg.audio_specific_config,
            video_chunks.len(),
            keyframe_count,
            total_video_bytes,
            audio_chunks.len(),
            total_aac_bytes,
            init_seg.len(),
            mp4.len(),
        );
    }

    #[test]
    fn live_mf_encoders_work_across_worker_threads_and_adapter_hooks() {
        use crate::WindowsAdapter;
        use s2_engine::PlatformAdapter;

        let adapter = WindowsAdapter::new();
        let codecs = adapter.media_codecs();
        for required in [
            "windows/mf-h264",
            "windows/mf-aac",
            "windows/wic-decode",
            "rust/fmp4-muxer",
            "rust/wav",
        ] {
            assert!(
                codecs.iter().any(|c| c == required),
                "expected `{required}` in media_codecs(): {codecs:?}"
            );
        }

        // Open encoders on calling thread, move into fresh worker thread (matching MediaPipelineHub).
        let mut h264 = adapter
            .open_h264_encoder(128, 96, 30)
            .expect("open_h264_encoder");
        let mut aac = adapter
            .open_aac_encoder(44_100, 1)
            .expect("open_aac_encoder(44100, 1)");

        let (v_count, a_count) = std::thread::spawn(move || {
            let rgb = vec![120u8; 128 * 96 * 3];
            let mut v = 0usize;
            for _ in 0..4 {
                if h264.encode_rgb(&rgb, 128, 96, 3000, false).unwrap().is_some() {
                    v += 1;
                }
            }
            v += h264.flush().unwrap().len();

            let pcm = vec![0.25_f32; AAC_FRAME_SAMPLES * 6];
            let a = aac.encode_pcm(&pcm, 1.0).unwrap().len();
            (v, a)
        })
        .join()
        .expect("worker thread join");

        assert!(v_count >= 1, "expected H.264 output on worker thread");
        assert!(a_count >= 1, "expected AAC output on worker thread");

        // Verify MP3 hook returns either a working ffmpeg/mp3 encoder or CapabilityUnavailable with siblings.
        match adapter.open_mp3_encoder(48_000, 2) {
            Ok(enc) => {
                assert_eq!(enc.encoder_name(), "ffmpeg/mp3");
                assert!(codecs.iter().any(|c| c == "ffmpeg/mp3"));
            }
            Err(S2Error::CapabilityUnavailable { siblings, .. }) => {
                assert!(siblings.iter().any(|s| s == "audio/aac"));
                assert!(siblings.iter().any(|s| s == "audio/wav"));
            }
            Err(other) => panic!("unexpected open_mp3_encoder error: {other:?}"),
        }
    }
}
